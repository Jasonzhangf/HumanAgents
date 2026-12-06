mod agy_backend;
mod bugs;
mod checkpoint_mgmt;
pub mod cluster;
pub mod qqbot;
pub mod codex_oauth;
mod escalation;
mod intake;
mod kernel_tool_dispatch;
mod memory;
pub mod patrol_jobs;
pub mod provider_health;
pub mod stats;
mod storage;
pub mod system_metrics;
mod task_archive;
mod browser_bridge;
mod tickets;
mod turn_loop;
mod web_search;
mod workspace;
mod zterm_bridge;

use crate::workspace::{load_or_init_workspaces, load_runtime_settings, write_file_atomic};
use ha_config::KernelRuntimeConfig;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::{
    task_create_op, task_handoff_op, TaskCreateInput,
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
use tokio::sync::{broadcast, watch, Notify};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTask {
    #[serde(flatten)]
    pub snapshot: TaskSnapshot,
    pub runtime_status: AgentRuntimeStatus,
    pub semantic_stage: String,
    #[serde(default)]
    pub waiting_on_timer: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatrolTickOutcome {
    Sent,
    DeferredBusy,
    Inactive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerScheduleRecord {
    pub timer_id: String,
    pub holder_agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub delay_secs: u64,
    pub reason: String,
    pub fire_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolSubscription {
    pub subscription_id: String,
    pub subscriber_agent: String,
    pub interval_secs: u64,
    pub task_ids: Vec<String>,
    pub reason: String,
    pub active: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StartupInferenceGateState {
    pub paused: bool,
    pub recent_restarts: usize,
    pub window_minutes: u64,
    pub pending_task_ids: Vec<String>,
    pub reason: Option<String>,
    pub triggered_at: Option<String>,
}

const STARTUP_STORM_WINDOW_SECS: i64 = 300; // 5 minutes
const STARTUP_STORM_THRESHOLD: usize = 3;   // >= 3 starts within 5 minutes -> single global gate

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTurnContext {
    pub(crate) holder: String,
    pub(crate) role: ConsoleAgentRole,
    pub(crate) workspace_cwd: Option<String>,
    pub(crate) checkpoint_count: usize,
    pub(crate) seen_journal_len: usize,
    pub(crate) messages: Vec<ha_types::ModelMessage>,
}

pub(crate) struct RuntimeState {
    pub(crate) tasks: HashMap<String, TaskSnapshot>,
    pub(crate) active: HashSet<String>,
    pub(crate) queue: VecDeque<String>,
    pub(crate) pending_requeue: HashSet<String>,
    pub(crate) abort_txs: HashMap<String, watch::Sender<bool>>,
    pub(crate) done_notifies: HashMap<String, Arc<Notify>>,
    pub(crate) live_turn_contexts: HashMap<String, LiveTurnContext>,
    pub(crate) project_overrides: HashMap<String, ProjectConcurrencyConfig>,
    pub(crate) workspaces: WorkspaceRegistry,
    pub(crate) sandbox_mode: SandboxMode,
    pub(crate) save_success_logs: bool,
    pub(crate) busy_input_mode: ha_types::BusyInputMode,
    pub(crate) queued_prompts: Vec<ha_types::QueuedPromptItem>,
    pub(crate) patrol_woken_parents: HashMap<String, String>,
    pub(crate) patrol_subscriptions: HashMap<String, PatrolSubscription>,
    pub(crate) patrol_jobs: HashMap<String, ha_types::PatrolJob>,
    pub(crate) safety_guard: ha_types::SafetyGuardConfig,
    pub(crate) pending_timers: HashMap<String, TimerScheduleRecord>,
    pub(crate) provider_pool: BTreeMap<String, ha_config::ProviderPoolEntry>,
    pub(crate) provider_health: BTreeMap<String, ha_operators::provider_health_op::ProviderHealthState>,
    pub(crate) subagent_defaults: BTreeMap<String, ha_config::SubagentDefaultConfig>,
    pub(crate) default_provider_id: Option<String>,
    pub(crate) default_model_id: Option<String>,
    pub(crate) quota_cache: HashMap<String, (Instant, Value)>,
    pub(crate) cluster: ha_operators::cluster_op::ClusterState,
    pub(crate) power_mode: ha_operators::system_metrics_op::PowerModeConfig,
    pub(crate) latest_system_metrics: Option<ha_operators::system_metrics_op::SystemMetricsSnapshot>,
    pub(crate) system_metrics_history: VecDeque<ha_operators::system_metrics_op::SystemMetricsSnapshot>,
    pub(crate) startup_inference_gate: StartupInferenceGateState,
    pub(crate) task_error_backoff: HashMap<String, (u32, Instant)>,
}

struct ActiveTaskGuard {
    rt: Arc<KernelRuntime>,
    task_id: String,
    done: Arc<Notify>,
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        let (requeued, idle_agent_with_queue) = {
            let mut st = self.rt.state.write().unwrap_or_else(|e| e.into_inner());
            st.active.remove(&self.task_id);
            st.abort_txs.remove(&self.task_id);
            st.done_notifies.remove(&self.task_id);
            let agent_key_opt = st
                .tasks
                .get(&self.task_id)
                .and_then(|t| t.agent_key.clone());
            let requeued = if st.pending_requeue.remove(&self.task_id) {
                if !st.queue.iter().any(|id| id == &self.task_id) {
                    st.queue.push_back(self.task_id.clone());
                }
                true
            } else {
                false
            };
            let idle_agent = if let Some(ak) = agent_key_opt {
                let role = ha_types::ConsoleAgentRole::from_agent_key(&ak);
                let is_user_facing = matches!(
                    role,
                    ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                );
                let still_active = st.active.iter().any(|aid| {
                    st.tasks
                        .get(aid)
                        .and_then(|t| t.agent_key.as_deref())
                        == Some(ak.as_str())
                });
                let has_queued = st.queued_prompts.iter().any(|q| q.agent_key == ak);
                if is_user_facing && !still_active && has_queued && !requeued {
                    Some(ak)
                } else {
                    None
                }
            } else {
                None
            };
            (requeued, idle_agent)
        };
        self.done.notify_waiters();
        if requeued {
            self.rt.drain_queue();
        }
        if let Some(ak) = idle_agent_with_queue {
            if tokio::runtime::Handle::try_current().is_ok() {
                let rt = Arc::clone(&self.rt);
                tokio::spawn(async move {
                    rt.flush_queued_prompts_if_agent_idle(&ak).await;
                });
            }
        }
    }
}

pub struct KernelRuntime {
    pub config: KernelRuntimeConfig,
    pub store: JsonlStore,
    pub(crate) client: Client,
    pub(crate) state: RwLock<RuntimeState>,
    event_tx: broadcast::Sender<Value>,
    pub(crate) pending_http_tunnels: std::sync::Mutex<
        HashMap<String, tokio::sync::oneshot::Sender<ha_operators::zterm_bridge_op::ZTermHttpTunnelResponse>>,
    >,
    pub(crate) sse_tunnel_tx: broadcast::Sender<ha_operators::zterm_bridge_op::ZTermSseTunnelEvent>,
    pub(crate) active_sse_relays: std::sync::Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    pub(crate) browser_bridge: browser_bridge::BrowserBridgeState,
    started_at: Instant,
    pub(crate) successful_requests: std::sync::atomic::AtomicU64,
    pub(crate) rejection_reflection_gen: std::sync::atomic::AtomicU64,
}

impl KernelRuntime {
    pub fn new(config: KernelRuntimeConfig, skip_recovery: bool) -> Arc<Self> {
        let store = JsonlStore::new(&config.data_root);
        let (event_tx, _) = broadcast::channel(512);
        let (sse_tunnel_tx, _) = broadcast::channel(512);
        let workspaces = load_or_init_workspaces(&config);
        let (saved_sandbox, saved_overrides, saved_save_success_logs, saved_busy_input_mode) =
            load_runtime_settings(&config.data_root);
        let initial_queued_prompts = workspace::load_queued_prompts(&config.data_root);
        let save_success_logs = std::env::var("HA_SAVE_SUCCESS_LOGS")
            .ok()
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(saved_save_success_logs);
        let initial_cluster = cluster::load_initial_cluster_state(&config.data_root);
        let initial_power_mode = system_metrics::load_initial_power_mode(
            &config.data_root,
            config.low_power,
            config.low_power_max_concurrency,
            config.low_power_memory_soft_limit_mb,
            config.low_power_cpu_soft_limit_pct,
            config.low_power_gpu_soft_limit_pct,
            config.cli_low_power_override,
        );
        let sandbox_mode = saved_sandbox.unwrap_or(config.sandbox.mode);
        let client = Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .tcp_keepalive(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());
        let initial_provider_pool = config.provider_pool.clone();
        let initial_subagent_defaults = config.subagent_defaults.clone();
        let initial_default_provider_id = config.default_provider_id.clone();
        let initial_default_model_id = config.default_model_id.clone();
        let initial_safety_guard = std::fs::read_to_string(config.data_root.join("safety-guard.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<ha_types::SafetyGuardConfig>(&s).ok())
            .unwrap_or_default();
        let runtime = Arc::new(Self {
            config,
            store,
            client,
            state: RwLock::new(RuntimeState {
                tasks: HashMap::new(),
                active: HashSet::new(),
                queue: VecDeque::new(),
                pending_requeue: HashSet::new(),
                abort_txs: HashMap::new(),
                done_notifies: HashMap::new(),
                live_turn_contexts: HashMap::new(),
                project_overrides: saved_overrides,
                workspaces,
                sandbox_mode,
                save_success_logs,
                busy_input_mode: saved_busy_input_mode,
                queued_prompts: initial_queued_prompts,
                patrol_woken_parents: HashMap::new(),
                patrol_subscriptions: HashMap::new(),
                patrol_jobs: HashMap::new(),
                safety_guard: initial_safety_guard,
                pending_timers: HashMap::new(),
                provider_pool: initial_provider_pool,
                provider_health: BTreeMap::new(),
                subagent_defaults: initial_subagent_defaults,
                default_provider_id: initial_default_provider_id,
                default_model_id: initial_default_model_id,
                quota_cache: HashMap::new(),
                cluster: initial_cluster,
                power_mode: initial_power_mode,
                latest_system_metrics: None,
                system_metrics_history: VecDeque::new(),
                startup_inference_gate: StartupInferenceGateState::default(),
                task_error_backoff: HashMap::new(),
            }),
            event_tx,
            pending_http_tunnels: std::sync::Mutex::new(HashMap::new()),
            sse_tunnel_tx,
            active_sse_relays: std::sync::Mutex::new(HashMap::new()),
            browser_bridge: browser_bridge::BrowserBridgeState::default(),
            started_at: Instant::now(),
            successful_requests: std::sync::atomic::AtomicU64::new(0),
            rejection_reflection_gen: std::sync::atomic::AtomicU64::new(0),
        });
        runtime.load_and_recover(skip_recovery);
        if !skip_recovery {
            runtime.ensure_today_daily_backup();
            runtime.restore_patrol_subscriptions();
            runtime.restore_and_spawn_patrol_jobs();
            runtime.restore_pending_timers();
            runtime.spawn_midnight_memory_consolidator();
            runtime.spawn_zterm_bridge_loop();
            runtime.spawn_browser_bridge_loop();
            runtime.spawn_cluster_infra_loop();
            runtime.spawn_system_metrics_loop();
            runtime.spawn_provider_health_probe_loop();
            runtime.spawn_subagent_stall_watchdog();
            runtime.spawn_storage_retention_loop();
        }
        runtime
    }

    pub(crate) fn read_state(&self) -> std::sync::RwLockReadGuard<'_, RuntimeState> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_state(&self) -> std::sync::RwLockWriteGuard<'_, RuntimeState> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    pub fn record_successful_request(&self) -> u64 {
        self.successful_requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1
    }

    pub fn successful_requests_count(&self) -> u64 {
        self.successful_requests
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Records a consecutive terminal error for `task_id` and returns the exponential backoff
    /// duration (5s -> 10s -> 20s -> 40s -> 60s cap) before this task may hit a provider again.
    pub(crate) fn record_task_error_backoff(&self, task_id: &str) -> std::time::Duration {
        let mut st = self.write_state();
        let prev_count = st.task_error_backoff.get(task_id).map(|(c, _)| *c).unwrap_or(0);
        let (next_count, delay) = ha_operators::retry_op::compute_task_error_backoff(prev_count);
        st.task_error_backoff
            .insert(task_id.to_string(), (next_count, Instant::now() + delay));
        delay
    }

    pub(crate) fn clear_task_error_backoff(&self, task_id: &str) {
        self.write_state().task_error_backoff.remove(task_id);
    }

    pub(crate) fn remaining_task_error_backoff(&self, task_id: &str) -> Option<(u32, std::time::Duration)> {
        let st = self.read_state();
        let &(count, until) = st.task_error_backoff.get(task_id)?;
        let now = Instant::now();
        if until > now {
            Some((count, until.duration_since(now)))
        } else {
            None
        }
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

    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.event_tx.subscribe()
    }

    pub fn broadcast_update(&self, kind: &str, payload: Value) {
        let _ = self.event_tx.send(json!({ "kind": kind, "data": payload }));
    }

    /// Startup self-check: compare persisted task states against live runtime state.
    /// For any interrupted non-terminal task, record `task.startup_self_check` and notify
    /// both its owner and dispatcher so the agent itself decides whether to resume, re-dispatch, or close.
    fn load_and_recover(self: &Arc<Self>, skip_recovery: bool) {
        let task_ids = self.store.list_task_ids();
        let mut interrupted_notices: Vec<(String, String, Option<String>, TaskStatus, String)> = Vec::new();
        for tid in task_ids {
            let Some(snap) = self.store.rebuild_task_snapshot(&tid) else {
                continue;
            };
            // Hydrate persisted patrol_wakeup signature so restarts never double-wake an already-woken wave.
            let entries = self.store.replay(&self.store.journal_path(&tid));
            if let Some(last_sig) = entries
                .iter()
                .rev()
                .find(|e| e.kind == "task.patrol_wakeup")
                .and_then(|e| e.data.get("signature").and_then(|v| v.as_str()))
            {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .patrol_woken_parents
                    .insert(tid.clone(), last_sig.to_string());
            }
            if let Some(rev_sig) = entries
                .iter()
                .rev()
                .find(|e| e.kind == "task.review_wakeup")
                .and_then(|e| e.data.get("signature").and_then(|v| v.as_str()))
            {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .patrol_woken_parents
                    .insert(rev_sig.to_string(), "woken".to_string());
            }
            let was_interrupted = !skip_recovery
                && !snap.archived
                && snap.stage != Some(TaskStage::Closed)
                && !snap.status.is_terminal()
                && snap.status != TaskStatus::Waiting
                && snap.status != TaskStatus::ReadyForReview
                && (snap.active_lease.is_some()
                    || matches!(snap.status, TaskStatus::Running | TaskStatus::Queued));
            if was_interrupted {
                let holder = snap
                    .current_owner
                    .clone()
                    .filter(|o| o != "user")
                    .or_else(|| snap.agent_key.clone())
                    .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                let mut sm = BTreeMap::new();
                sm.insert("previousStatus".into(), Value::String(format!("{:?}", snap.status)));
                sm.insert("currentStatus".into(), Value::String("Stopped".into()));
                sm.insert("reason".into(), Value::String("server_restart_interrupted".into()));
                let _ = self
                    .store
                    .append(&self.store.journal_path(&tid), "task.startup_self_check", sm);
                interrupted_notices.push((
                    tid.clone(),
                    holder,
                    snap.creator_id.clone(),
                    snap.status,
                    snap.title.clone(),
                ));
            }
            self.state.write().unwrap_or_else(|e| e.into_inner()).tasks.insert(tid, snap);
        }

        // Global Startup Restart-Storm Gate (replaces per-task/per-agent restart approvals):
        // Track recent process startups in `<data_root>/startup-history.json`. If >= 3 restarts
        // happen within 5 minutes AND there are interrupted/queued tasks to run, pause inference
        // globally with ONE single confirmation switch ("是否继续推理？") for both headless & UI.
        let recent_restarts = if !skip_recovery {
            self.record_and_count_recent_startups()
        } else {
            0
        };
        let storm_gate_triggered =
            !skip_recovery && recent_restarts >= STARTUP_STORM_THRESHOLD && !interrupted_notices.is_empty();
        if storm_gate_triggered {
            let pending_ids: Vec<String> = interrupted_notices.iter().map(|(tid, ..)| tid.clone()).collect();
            let reason = format!(
                "检测到 {} 分钟内连续启动 {} 次，为防止重启风暴造成无效推理，已暂停自动推理（待恢复任务 {} 个）。请确认是否继续推理？",
                STARTUP_STORM_WINDOW_SECS / 60,
                recent_restarts,
                pending_ids.len()
            );
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.startup_inference_gate = StartupInferenceGateState {
                    paused: true,
                    recent_restarts,
                    window_minutes: (STARTUP_STORM_WINDOW_SECS / 60) as u64,
                    pending_task_ids: pending_ids,
                    reason: Some(reason),
                    triggered_at: Some(chrono::Utc::now().to_rfc3339()),
                };
            }
        } else {
            for (tid, holder, creator_opt, prev_status, title) in interrupted_notices {
                let notice = format!(
                    "[启动自检·唤醒当前责任人] 任务「{title}」（{tid}）重启前持久化状态为 {:?}，当前责任人为 {}（尚未交回或关闭）。框架已自动唤醒当前责任人继续处理并交回结果。",
                    prev_status, holder
                );
                let _ = self.send_agent_comm("framework-self-check", &holder, "启动自检：唤醒当前责任人", &notice);
                if let Some(creator) = creator_opt {
                    if creator != holder {
                        let _ = self.send_agent_comm("framework-self-check", &creator, "启动自检：已唤醒执行责任人", &notice);
                    }
                }
                self.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": tid,
                        "currentOwner": holder,
                        "previousStatus": format!("{:?}", prev_status),
                        "currentStatus": "queued",
                        "reason": "server_restart_wake_current_owner",
                    }),
                );
                let _ = self.enqueue(&tid);
            }
        }
        // Open-Ticket Continuity Law: on restart, any Ticket that is still Open/InProgress
        // (not Resolved/Rejected) wakes its current holder (`assignee_agent_key`) if its linked
        // session was stopped/closed, so unresolved Tickets NEVER stall across restarts.
        if !skip_recovery {
            let open_tickets: Vec<ha_types::TicketRecord> = self
                .list_structured_tickets(None)
                .into_iter()
                .filter(|t| matches!(t.status, ha_types::TicketStatus::Open | ha_types::TicketStatus::InProgress))
                .collect();
            for tkt in open_tickets {
                if let Some(ref linked_tid) = tkt.linked_task_id {
                    let should_wake_holder = self
                        .get_task(linked_tid)
                        .map(|p| {
                            !p.snapshot.archived
                                && p.snapshot.stage != Some(TaskStage::Closed)
                                && !matches!(
                                    p.snapshot.status,
                                    TaskStatus::Running
                                        | TaskStatus::Queued
                                        | TaskStatus::Waiting
                                        | TaskStatus::Blocked
                                        | TaskStatus::Failed
                                        | TaskStatus::Succeeded
                                )
                        })
                        .unwrap_or(false);
                    if should_wake_holder {
                        if let Some(p) = self.get_task(linked_tid) {
                            let _ = self.reuse_or_reopen_session(
                                linked_tid,
                                p.snapshot.status,
                                p.snapshot.stage == Some(TaskStage::Closed),
                                &tkt.title,
                                &format!(
                                    "服务重启恢复：Ticket {} 尚未关闭，你是当前持有者，请继续推进直到按合同交还给 {}。",
                                    tkt.ticket_id, tkt.from_agent_key
                                ),
                                Some(&tkt.ticket_id),
                                &[],
                                "重启唤醒未关闭 Ticket",
                            );
                        }
                    }
                }
            }
            let _ = self.inspect_task_anomalies();
            self.dispatch_manager_startup_diagnostics();
        }
    }

    /// Computes the 4-step Manager Scope Diagnosis for a project (or global scope when `project_id` is None).
    pub fn diagnose_project_scope(
        &self,
        project_id: Option<&str>,
    ) -> ha_operators::dag_sched_op::ManagerScopeDiagnosis {
        let tasks = self.list_tasks(project_id);
        let proj_cfg = self.get_project_concurrency(project_id);
        let (global_busy, active_snapshot, queued_snapshot) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let qset: HashSet<String> = st.queue.iter().cloned().collect();
            (st.active.len(), st.active.clone(), qset)
        };
        let project_busy = tasks
            .iter()
            .filter(|t| t.runtime_status == AgentRuntimeStatus::Busy)
            .count();
        let global_free = self.config.max_concurrent_tasks.saturating_sub(global_busy);
        let project_free = proj_cfg.max_concurrency.saturating_sub(project_busy);
        let available_slots = global_free.min(project_free);
        let scoped: HashMap<String, TaskSnapshot> = tasks
            .into_iter()
            .filter(|t| !t.snapshot.title.starts_with("[启动诊断]"))
            .map(|t| (t.snapshot.task_id.clone(), t.snapshot))
            .collect();
        ha_operators::dag_sched_op::diagnose_manager_scope(
            &scoped,
            &active_snapshot,
            &queued_snapshot,
            available_slots,
        )
    }

    /// Startup Manager Self-Diagnosis: on startup, every project manager (CEO for global project,
    /// `<projectId>:explicit` for each workspace project) checks its scope for state anomalies or
    /// unscheduled runnable tasks. When found, the manager is woken with a structured 4-step
    /// diagnosis task (1. Locate state -> 2. Repair anomalies -> 3. Rank runnable tasks -> 4. Run concurrently).
    pub fn dispatch_manager_startup_diagnostics(self: &Arc<Self>) -> Vec<String> {
        let managers: Vec<(String, String, String, Option<String>)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::new();
            for gp in &st.workspaces.global_projects {
                let key = if gp.id == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
                    ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
                } else {
                    ha_types::agent_key_for_project(&gp.id, ConsoleAgentRole::Explicit)
                };
                out.push((
                    gp.id.clone(),
                    gp.name.clone(),
                    key,
                    if gp.cwd.trim().is_empty() { None } else { Some(gp.cwd.clone()) },
                ));
            }
            for ws in &st.workspaces.workspaces {
                for p in &ws.projects {
                    let key = ha_types::agent_key_for_project(&p.id, ConsoleAgentRole::Explicit);
                    out.push((
                        p.id.clone(),
                        p.name.clone(),
                        key,
                        if p.cwd.trim().is_empty() { None } else { Some(p.cwd.clone()) },
                    ));
                }
            }
            out
        };

        let mut woken_tasks = Vec::new();
        for (pid, pname, manager_key, cwd) in managers {
            let diag_scope = if manager_key == ha_types::DEFAULT_CEO_AGENT_KEY {
                None
            } else {
                Some(pid.as_str())
            };
            let diag = self.diagnose_project_scope(diag_scope);
            if diag.anomalies.is_empty() && diag.prioritized_runnable.is_empty() {
                continue;
            }
            let existing_diag_id: Option<(String, bool)> = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                st.tasks.values().find_map(|t| {
                    if !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && t.title.starts_with("[启动诊断]")
                        && t.agent_key.as_deref() == Some(manager_key.as_str())
                    {
                        let busy = st.active.contains(&t.task_id)
                            || st.queue.iter().any(|q| q == &t.task_id);
                        Some((t.task_id.clone(), busy))
                    } else {
                        None
                    }
                })
            };
            if let Some((tid, already_busy)) = existing_diag_id {
                if !already_busy {
                    let _ = self.enqueue(&tid);
                    woken_tasks.push(tid);
                }
                continue;
            }

            let anomaly_lines: Vec<String> = diag
                .anomalies
                .iter()
                .take(15)
                .map(|a| {
                    format!(
                        "- [{}] {} ({:?}) — {} -> 建议：{}",
                        a.kind, a.task_id, a.status, a.reason, a.recommended_action
                    )
                })
                .collect();
            let runnable_lines: Vec<String> = diag
                .prioritized_runnable
                .iter()
                .take(10)
                .enumerate()
                .map(|(idx, r)| {
                    format!(
                        "{}. {} ({:?}, bottleneck={}) — {}",
                        idx + 1,
                        r.task_id,
                        r.status,
                        r.bottleneck_score,
                        r.title
                    )
                })
                .collect();
            let identity_line = if ha_types::is_global_project(&pid) {
                format!(
                    "你是「{pname}」节点（{manager_key}，全局协调与指挥中枢，非具体代码项目），拥有本全局作用域及跨项目协调任务状态的管理与修复权限。"
                )
            } else {
                format!(
                    "你是项目「{pname}」（{pid}）的显式 Manager（{manager_key}），拥有本项目作用域全部任务状态的管理与修复权限。"
                )
            };
            let directive = format!(
                "[启动诊断 · Manager 四步自检与异常修复]\n{identity_line}\n\n系统启动扫描发现：状态异常 {} 项、待执行/可恢复任务 {} 项、当前可用并发槽位 {}。\n\n【异常清单】\n{}\n\n【待执行任务优先级排序】\n{}\n\n【建议首波并发批次】\n{}\n\n请严格按以下四步顺序执行：\n1. 定位当前状态：调用 scope.status 核对本作用域实时活跃任务与依赖（跳过已完成、已审批、已过时的历史项，严禁反复审计或重复验收）；\n2. 自主修复与拍板：对孤儿/已吸收待验收任务调用 task.close 收口，对已解决 Ticket 分诊任务收口，对中断/卡死任务按需 task.resume 或 task.close；所有常规工程、审查、合并与收口决策一律按最正规、合架构、安全的方式由你自主拍板推进，严禁调用 ask.user 询问常规工程策略（仅当确实无法在正常正规安全条件下执行时，项目显式 Agent 上报 CEO，由 CEO 统一决定是否寻求人类裁决）；\n3. 确认待执行任务排序：按瓶颈度与依赖关系排序；\n4. 并发推进：在可用槽位与 writeScope 无冲突约束下并发恢复或派发任务，全部处理完毕后调用 task.close 输出本轮诊断修复摘要。",
                diag.anomalies.len(),
                diag.prioritized_runnable.len(),
                diag.available_slots,
                if anomaly_lines.is_empty() { "无".to_string() } else { anomaly_lines.join("\n") },
                if runnable_lines.is_empty() { "无".to_string() } else { runnable_lines.join("\n") },
                if diag.concurrent_batch_ids.is_empty() {
                    "无".to_string()
                } else {
                    diag.concurrent_batch_ids.join(", ")
                },
            );
            let title = format!("[启动诊断] {pname} 状态自检与异常修复");
            if let Ok(created) = self.create_task(
                TaskCreateInput {
                    title,
                    directive,
                    creator_id: Some("user".into()),
                    initial_owner: Some(manager_key.clone()),
                    project_id: Some(pid.clone()),
                    workspace_cwd: cwd,
                    agent_key: Some(manager_key.clone()),
                    ..Default::default()
                },
                true,
            ) {
                woken_tasks.push(created.snapshot.task_id);
            }
        }
        woken_tasks
    }

    /// Framework-authoritative task projection: `active` & `queue` override any stale journal state.
    pub fn project_task(&self, snap: &TaskSnapshot) -> ProjectedTask {
        let (is_active, is_queued) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let act = st.active.contains(&snap.task_id) && snap.status != TaskStatus::Waiting;
            let q = st.queue.iter().any(|id| id == &snap.task_id) && !act;
            (act, q)
        };
        let mut effective = snap.clone();
        if is_active {
            effective.status = TaskStatus::Running;
        } else if is_queued {
            effective.status = TaskStatus::Queued;
        } else if effective.status == TaskStatus::Running {
            effective.status = TaskStatus::Stopped;
        }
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
        // Never synthesize a fake human permission approval for a provider/runtime error (`effective.error.is_some()`)
        // OR for a rejected independent Reviewer subagent (review rejections bounce directly back to the
        // parent Implicit Orchestrator for revision, never to the human Approval Inbox).
        let is_provider_error_without_approval = effective.error.is_some()
            && effective.waiting_question.is_none()
            && effective.pending_ask.is_none();
        let is_reviewer_rejection_without_ask = effective.subagent_role
            == Some(ha_types::SubagentRole::Reviewer)
            && effective.waiting_question.is_none()
            && effective.pending_ask.is_none();
        if effective.pending_approval.is_none()
            && !is_provider_error_without_approval
            && !is_reviewer_rejection_without_ask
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
                self.build_escalation_chain(&effective, &req_by, &kind);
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
        let waiting_on_timer = !is_active
            && self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .pending_timers
                .values()
                .any(|tmr| tmr.task_id.as_deref() == Some(effective.task_id.as_str()));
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
        let semantic_stage = if waiting_on_timer {
            "等待定时唤醒".to_string()
        } else {
            to_semantic_stage(effective.status, effective.stage).to_string()
        };
        ProjectedTask {
            snapshot: effective,
            runtime_status,
            semantic_stage,
            waiting_on_timer,
        }
    }

    pub fn task_belongs_to_project(&self, task: &TaskSnapshot, project_id: &str) -> bool {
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
        if let Some(proj_cwd) = self.find_project_cwd(project_id) {
            if !proj_cwd.is_empty() && task.workspace_cwd.as_deref() == Some(proj_cwd.as_str()) {
                return true;
            }
        }
        false
    }

    pub fn get_safety_guard(&self) -> ha_types::SafetyGuardConfig {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .safety_guard
            .clone()
    }

    pub fn set_safety_guard(
        &self,
        cfg: ha_types::SafetyGuardConfig,
    ) -> Result<ha_types::SafetyGuardConfig, KernelError> {
        ha_operators::tool_ops::validate_safety_guard_config(&cfg)
            .map_err(KernelError::Invalid)?;
        if let Ok(raw) = serde_json::to_string_pretty(&cfg) {
            let _ = write_file_atomic(&self.config.data_root.join("safety-guard.json"), &raw);
        }
        self.state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .safety_guard = cfg.clone();
        self.broadcast_update("safety_guard.updated", json!({ "enabled": cfg.enabled }));
        Ok(cfg)
    }

    pub fn reset_safety_guard(&self) -> ha_types::SafetyGuardConfig {
        let def = ha_types::SafetyGuardConfig::default();
        let _ = self.set_safety_guard(def.clone());
        def
    }

    pub fn list_tasks(&self, project_id: Option<&str>) -> Vec<ProjectedTask> {
        self.list_tasks_raw(project_id, false)
    }

    pub(crate) fn list_tasks_raw(
        &self,
        project_id: Option<&str>,
        include_archived: bool,
    ) -> Vec<ProjectedTask> {
        let snaps: Vec<TaskSnapshot> = self
            .state
            .read()
            .unwrap()
            .tasks
            .values()
            .cloned()
            .collect();
        let mut out: Vec<ProjectedTask> = snaps
            .iter()
            .filter(|t| include_archived || !t.archived)
            .filter(|t| match project_id {
                None => true,
                Some(pid) => self.task_belongs_to_project(t, pid),
            })
            .map(|s| self.project_task(s))
            .collect();
        out.sort_by(|a, b| b.snapshot.updated_at.cmp(&a.snapshot.updated_at));
        out
    }

    /// Agent-scoped task list (excludes archived tasks by default):
    /// - CEO (`<proj>:ceo`, e.g. `global:ceo`): strictly scoped to CEO's own global control center (`global`),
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
        let snap = self.read_state().tasks.get(task_id).cloned()?;
        Some(self.project_task(&snap))
    }

    /// Maximum concurrent live Implicit Agent sessions allowed per project.
    pub const MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT: usize = 8;

    /// Helper to reopen (if closed/stopped) and deliver new input into an existing session.
    fn reuse_or_reopen_session(
        self: &Arc<Self>,
        existing_tid: &str,
        existing_status: TaskStatus,
        existing_closed: bool,
        title: &str,
        directive: &str,
        ticket_id: Option<&str>,
        images: &[ImageAttachment],
        banner_tag: &str,
    ) -> Result<ProjectedTask, KernelError> {
        if existing_closed
            || matches!(
                existing_status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            )
        {
            let mut reopen_data = BTreeMap::new();
            reopen_data.insert("reason".into(), Value::String(banner_tag.to_string()));
            let _ = self.store.append(
                &self.store.journal_path(existing_tid),
                "task.reopened",
                reopen_data,
            );
        }
        let coalesced_note = format!("[{banner_tag} · {title}]\n{directive}");
        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String(coalesced_note));
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(images) {
                inp.insert("images".into(), v);
            }
        }
        let _ = self
            .store
            .append(&self.store.journal_path(existing_tid), "task.input", inp);
        if let Some(incoming_tkt) = ticket_id.filter(|s| !s.trim().is_empty()) {
            // Preserve any existing active ticket_id on the reused Main Session so concurrent
            // tickets do not clobber earlier ticket lineage.
            let already_has_tkt = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .get(existing_tid)
                .and_then(|t| t.ticket_id.as_deref())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if !already_has_tkt {
                let mut upd = BTreeMap::new();
                upd.insert("ticketId".into(), Value::String(incoming_tkt.to_string()));
                let _ = self
                    .store
                    .append(&self.store.journal_path(existing_tid), "task.updated", upd);
            }
        }
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(existing_tid) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(existing_tid.to_string(), rebuilt);
        }
        if !matches!(existing_status, TaskStatus::Waiting | TaskStatus::Blocked) {
            let is_active = {
                let mut st = self.write_state();
                if st.active.contains(existing_tid) {
                    st.pending_requeue.insert(existing_tid.to_string());
                    true
                } else {
                    false
                }
            };
            if !is_active {
                let _ = self.enqueue(existing_tid);
            }
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": existing_tid, "reused": true }),
        );
        self.get_task(existing_tid)
            .ok_or_else(|| KernelError::UnknownTask(existing_tid.to_string()))
    }

    pub fn create_task(
        self: &Arc<Self>,
        input: TaskCreateInput,
        auto_dispatch: bool,
    ) -> Result<ProjectedTask, KernelError> {
        // 1) Explicit / CEO Single Persistent Main Session Law:
        //    Every Explicit Agent and CEO has ONE canonical Main Session. Unless explicitly
        //    creating a side topic, ALL new user requests, tickets, and restarts reuse/reopen
        //    that single Main Session instead of spawning a new session each time.
        // 2) Implicit Agent 3-Step Session Routing & Reuse Law (max 8 live sessions/project):
        //    Step 1: Route to live session holding the ticket (or matching topic).
        //    Step 2: Wake/reopen a same-day historical session (or closed session bound to an
        //            unresolved ticket).
        //    Step 3: Only open a new Implicit session if Steps 1 & 2 miss.
        if auto_dispatch {
            let raw_target_key = input
                .agent_key
                .as_deref()
                .or(input.initial_owner.as_deref())
                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
            let canonical_target_owned = if raw_target_key.starts_with("remote:") {
                input
                    .project_id
                    .as_deref()
                    .filter(|p| !p.trim().is_empty() && *p != ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                    .map(|pid| ha_types::default_explicit_agent_for_project(pid))
                    .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string())
            } else {
                raw_target_key.to_string()
            };
            let target_key = canonical_target_owned.as_str();
            let target_role = ConsoleAgentRole::from_agent_key(target_key);
            if matches!(target_role, ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo) {
                let existing_main = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let is_for_target = |t: &&TaskSnapshot| {
                        !t.archived && t.agent_key.as_deref() == Some(target_key)
                    };
                    // Prefer currently live main session; otherwise reuse/reopen the latest main session
                    st.tasks
                        .values()
                        .filter(|t| {
                            is_for_target(t)
                                && t.stage != Some(TaskStage::Closed)
                                && matches!(
                                    t.status,
                                    TaskStatus::Created
                                        | TaskStatus::Queued
                                        | TaskStatus::Running
                                        | TaskStatus::Waiting
                                        | TaskStatus::Blocked
                                )
                        })
                        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                        .or_else(|| {
                            st.tasks
                                .values()
                                .filter(|t| is_for_target(t))
                                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                        })
                        .map(|t| (t.task_id.clone(), t.status, t.stage == Some(TaskStage::Closed)))
                };
                if let Some((existing_tid, existing_status, existing_closed)) = existing_main {
                    return self.reuse_or_reopen_session(
                        &existing_tid,
                        existing_status,
                        existing_closed,
                        &input.title,
                        &input.directive,
                        input.ticket_id.as_deref(),
                        &input.images,
                        "复用唯一显式主 Session",
                    );
                }
            } else if target_role == ConsoleAgentRole::Implicit && input.subagent_role.is_none() {
                let today_prefix = chrono::Utc::now().format("%Y-%m-%d").to_string();
                let norm_title = input.title.trim().to_lowercase();
                let target_proj = input
                    .project_id
                    .as_deref()
                    .or_else(|| {
                        let p = ha_types::project_id_from_agent_key(target_key);
                        if p.is_empty() { None } else { Some(p) }
                    });
                let reusable = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let same_implicit = |t: &&TaskSnapshot| {
                        !t.archived
                            && t.subagent_role.is_none()
                            && t.agent_key.as_deref() == Some(target_key)
                            && target_proj
                                .map(|p| t.project_id.as_deref() == Some(p))
                                .unwrap_or(true)
                    };
                    // Step 1: Match by exact ticketId (live OR closed unresolved ticket -> wake it!)
                    let by_ticket = input.ticket_id.as_deref().and_then(|tkt| {
                        st.tasks
                            .values()
                            .filter(|t| same_implicit(t) && t.ticket_id.as_deref() == Some(tkt))
                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    });
                    // Step 2: Match live or same-day historical session with same normalized title
                    let by_today = if by_ticket.is_none() && !norm_title.is_empty() {
                        st.tasks
                            .values()
                            .filter(|t| {
                                same_implicit(t)
                                    && t.title.trim().to_lowercase() == norm_title
                                    && (t.stage != Some(TaskStage::Closed)
                                        || t.updated_at.starts_with(&today_prefix)
                                        || t.created_at.starts_with(&today_prefix))
                            })
                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    } else {
                        None
                    };
                    by_ticket
                        .or(by_today)
                        .map(|t| (t.task_id.clone(), t.status, t.stage == Some(TaskStage::Closed)))
                };
                if let Some((existing_tid, existing_status, existing_closed)) = reusable {
                    return self.reuse_or_reopen_session(
                        &existing_tid,
                        existing_status,
                        existing_closed,
                        &input.title,
                        &input.directive,
                        input.ticket_id.as_deref(),
                        &input.images,
                        "复用/唤醒隐式 Session",
                    );
                }
            }
        }
        {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if !input.depends_on.is_empty() {
                ha_operators::dag_sched_op::validate_dag_dependencies(None, &input.depends_on, &st.tasks)
                    .map_err(KernelError::Invalid)?;
            }
            if let Some(ref pid) = input.parent_task_id {
                // Depth guard (<= 5) and per-parent fan-out guard (<= 32)
                let mut depth = 1usize;
                let mut cur = Some(pid.as_str());
                let mut seen = HashSet::new();
                while let Some(c) = cur {
                    if !seen.insert(c) {
                        break;
                    }
                    if let Some(p) = st.tasks.get(c) {
                        if let Some(ref pp) = p.parent_task_id {
                            depth += 1;
                            cur = Some(pp.as_str());
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                if depth > 5 {
                    return Err(KernelError::Invalid(format!(
                        "任务派生深度超限（depth={depth} > 5），拒绝递归派发以防死循环"
                    )));
                }
                let child_count = st
                    .tasks
                    .values()
                    .filter(|t| !t.archived && t.parent_task_id.as_deref() == Some(pid.as_str()))
                    .count();
                if child_count >= 32 {
                    return Err(KernelError::Invalid(format!(
                        "父任务 {pid} 子任务数已达上限（32），请先收口已有波次后再派发"
                    )));
                }
            }
        }
        let snap = task_create_op(&self.store, input)?;
        let tid = snap.task_id.clone();
        self.write_state().tasks.insert(tid.clone(), snap.clone());
        if let Some(target_key) = snap.agent_key.as_deref() {
            if ConsoleAgentRole::from_agent_key(target_key) == ConsoleAgentRole::Implicit {
                let caller_label = snap
                    .creator_id
                    .as_deref()
                    .map(ha_types::display_name_for_agent_key)
                    .unwrap_or_else(|| "上游调用方".to_string());
                let incoming = format!("[来自 {caller_label}] {}", snap.directive);
                self.append_chat("user", &incoming, Some(target_key), Some(&tid), &[]);
            }
        }
        self.broadcast_update("task.created", json!({ "taskId": tid }));
        if auto_dispatch {
            self.enqueue(&tid)?;
        }
        Ok(self.get_task(&tid).unwrap())
    }

    pub fn enqueue(self: &Arc<Self>, task_id: &str) -> Result<(), KernelError> {
        {
            let mut st = self.write_state();
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
            if st.active.contains(task_id) || st.queue.iter().any(|id| id == task_id) {
                return Ok(());
            }
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "task.queued", BTreeMap::new());
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                st.tasks.insert(task_id.to_string(), rebuilt);
            }
            st.queue.push_back(task_id.to_string());
        }
        self.drain_queue();
        Ok(())
    }

    fn collect_live_descendants(&self, root_ids: &[String]) -> Vec<String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut seen: HashSet<String> = root_ids.iter().cloned().collect();
        let mut bfs: VecDeque<String> = root_ids.iter().cloned().collect();
        let mut descendants = Vec::new();
        while let Some(pid) = bfs.pop_front() {
            for t in st.tasks.values() {
                if t.archived || t.stage == Some(TaskStage::Closed) {
                    continue;
                }
                if t.parent_task_id.as_deref() == Some(pid.as_str()) && seen.insert(t.task_id.clone()) {
                    let is_live = st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || matches!(
                            t.status,
                            TaskStatus::Running
                                | TaskStatus::Queued
                                | TaskStatus::Created
                                | TaskStatus::Waiting
                                | TaskStatus::Blocked
                        );
                    if is_live {
                        descendants.push(t.task_id.clone());
                    }
                    bfs.push_back(t.task_id.clone());
                }
            }
        }
        descendants
    }

    async fn stop_task_set_internal(
        self: &Arc<Self>,
        task_ids: &[String],
        reason: &str,
        reconcile_plan: bool,
    ) -> Vec<String> {
        let mut unique_ids: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for id in task_ids {
            if seen.insert(id.clone()) {
                unique_ids.push(id.clone());
            }
        }
        if unique_ids.is_empty() {
            return Vec::new();
        }
        let id_set: HashSet<String> = unique_ids.iter().cloned().collect();
        let (txs, notifies) = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.queue.retain(|id| !id_set.contains(id));
            for id in &unique_ids {
                st.pending_requeue.remove(id);
            }
            let mut txs = Vec::new();
            let mut notifies = Vec::new();
            for id in &unique_ids {
                if let Some(tx) = st.abort_txs.remove(id) {
                    txs.push(tx);
                }
                if let Some(n) = st.done_notifies.get(id).cloned() {
                    notifies.push(n);
                }
            }
            (txs, notifies)
        };
        for tx in txs {
            let _ = tx.send(true);
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        for done in notifies {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(rem, done.notified()).await;
        }
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            for id in &unique_ids {
                st.active.remove(id);
                st.done_notifies.remove(id);
                st.pending_requeue.remove(id);
            }
        }
        let mut stopped = Vec::new();
        for tid in &unique_ids {
            let snap_before = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .get(tid)
                .cloned();
            let Some(snap_b) = snap_before else {
                continue;
            };
            let stop_summary = format!("任务「{}」已停止：{reason}", snap_b.title);
            let _ = commit_checkpoint(
                &self.store,
                tid,
                CommitCheckpointInput {
                    outcome: "stopped".into(),
                    summary: stop_summary.clone(),
                    turn_count: snap_b.turn_count + 1,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: stop_summary.clone(),
                        purpose: Some(snap_b.title.clone()),
                        process: Some("停止本轮执行并写入收口 checkpoint".into()),
                        result: Some(stop_summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(tid) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(tid.clone(), rebuilt);
            }
            if reconcile_plan {
                self.reconcile_plan_steps_on_terminal(tid, "stopped");
            }
            self.emit_explicit_session_summary_if_top_level(tid, &stop_summary);
            self.broadcast_update("task.stopped", json!({ "taskId": tid, "reason": reason }));
            stopped.push(tid.clone());
        }
        stopped
    }

    pub async fn stop_task(self: &Arc<Self>, task_id: &str, reason: &str) -> Result<ProjectedTask, KernelError> {
        {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if !st.tasks.contains_key(task_id) {
                return Err(KernelError::UnknownTask(task_id.to_string()));
            }
        }
        let mut to_stop = vec![task_id.to_string()];
        if reason != "steered" {
            to_stop.extend(self.collect_live_descendants(&[task_id.to_string()]));
        }
        let _ = self.stop_task_set_internal(&to_stop, reason, reason != "steered").await;
        if reason != "steered" {
            self.notify_dag_reevaluation(task_id, "task_stopped");
            self.drain_queue();
        }
        Ok(self.get_task(task_id).unwrap())
    }

    /// Stop all live/queued tasks belonging to a specific agent (CEO, explicit, or implicit)
    /// AND automatically cascade-stop all of their descendant sub-agent tasks.
    pub async fn stop_agent_cascade(self: &Arc<Self>, agent_key: &str, reason: &str) -> Value {
        let root_ids: Vec<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter(|t| {
                    t.agent_key.as_deref() == Some(agent_key)
                        || t.current_owner.as_deref() == Some(agent_key)
                })
                .filter(|t| {
                    st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || matches!(
                            t.status,
                            TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                        )
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        let mut all_ids = root_ids.clone();
        all_ids.extend(self.collect_live_descendants(&root_ids));
        let stopped = self.stop_task_set_internal(&all_ids, reason, true).await;
        self.broadcast_update(
            "runtime.agent_stopped",
            json!({ "agentKey": agent_key, "stoppedTaskIds": stopped, "reason": reason }),
        );
        json!({
            "ok": true,
            "agentKey": agent_key,
            "stoppedTaskIds": stopped,
            "count": stopped.len(),
        })
    }

    /// Global emergency brake: immediately halt ALL reasoning from CEO down through every
    /// project explicit agent, implicit agent, and sub-agent without re-triggering the queue.
    pub async fn stop_all_reasoning(self: &Arc<Self>, reason: &str) -> Value {
        let all_live_ids: Vec<String> = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.queue.clear();
            st.pending_requeue.clear();
            let mut ids: HashSet<String> = st.active.iter().cloned().collect();
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && matches!(t.status, TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created)
                {
                    ids.insert(t.task_id.clone());
                }
            }
            ids.into_iter().collect()
        };
        let stopped = self.stop_task_set_internal(&all_live_ids, reason, true).await;
        if !stopped.is_empty() {
            let p = self.paused_tasks_path();
            if let Ok(raw) = serde_json::to_string_pretty(&stopped) {
                let tmp = p.with_extension("json.tmp");
                if std::fs::write(&tmp, raw).is_ok() {
                    let _ = std::fs::rename(&tmp, &p);
                }
            }
        }
        self.broadcast_update(
            "runtime.emergency_stop",
            json!({ "stoppedTaskIds": stopped, "reason": reason }),
        );
        json!({
            "ok": true,
            "stoppedTaskIds": stopped,
            "count": stopped.len(),
        })
    }

    pub(crate) fn paused_tasks_path(&self) -> std::path::PathBuf {
        self.config.data_root.join("paused-tasks.json")
    }

    pub(crate) fn live_turn_context_path(&self, task_id: &str) -> std::path::PathBuf {
        self.config
            .data_root
            .join("tasks")
            .join(task_id)
            .join("live-turn-context.json")
    }

    /// Persists a task's live turn message history both in memory and atomically on disk
    /// (`~/.humanagent/tasks/<task_id>/live-turn-context.json`) so pause/stop/restart all
    /// resume in-place without rebuilding a fresh live turn or invalidating KV cache.
    pub(crate) fn save_live_turn_context(&self, task_id: &str, mut ctx: LiveTurnContext) {
        while ctx
            .messages
            .last()
            .map(|m| m.role == ha_types::MessageRole::Assistant && !m.tool_calls.is_empty())
            .unwrap_or(false)
        {
            ctx.messages.pop();
        }
        if ctx.messages.is_empty() {
            return;
        }
        let path = self.live_turn_context_path(task_id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(raw) = serde_json::to_string(&ctx) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, raw).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
        self.write_state()
            .live_turn_contexts
            .insert(task_id.to_string(), ctx);
    }

    /// Loads a saved live turn context from memory first, falling back to disk after a daemon restart.
    pub(crate) fn take_live_turn_context(&self, task_id: &str) -> Option<LiveTurnContext> {
        if let Some(ctx) = self.write_state().live_turn_contexts.remove(task_id) {
            return Some(ctx);
        }
        let path = self.live_turn_context_path(task_id);
        let raw = std::fs::read_to_string(&path).ok()?;
        serde_json::from_str::<LiveTurnContext>(&raw).ok()
    }

    /// Clears persisted live turn context (called ONLY when a task ends terminally: Closed/Succeeded/Failed).
    pub(crate) fn clear_live_turn_context(&self, task_id: &str) {
        self.write_state().live_turn_contexts.remove(task_id);
        let _ = std::fs::remove_file(self.live_turn_context_path(task_id));
    }

    /// Global resume: restarts all tasks frozen by `stop_all_reasoning` (or any remaining
    /// non-archived, non-closed `Stopped` tasks) in-place using their persisted `LiveTurnContext`.
    pub async fn resume_all_reasoning(self: &Arc<Self>) -> Value {
        let p = self.paused_tasks_path();
        let saved_ids: Vec<String> = std::fs::read_to_string(&p)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default();
        let mut target_ids: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        {
            let st = self.read_state();
            for tid in saved_ids {
                if let Some(t) = st.tasks.get(&tid) {
                    if !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(t.status, TaskStatus::Stopped | TaskStatus::Waiting | TaskStatus::Queued)
                        && seen.insert(tid.clone())
                    {
                        target_ids.push(tid);
                    }
                }
            }
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && t.status == TaskStatus::Stopped
                    && seen.insert(t.task_id.clone())
                {
                    target_ids.push(t.task_id.clone());
                }
            }
        }
        let _ = std::fs::remove_file(&p);
        let mut resumed: Vec<String> = Vec::new();
        for tid in target_ids {
            if self.enqueue(&tid).is_ok() {
                resumed.push(tid);
            }
        }
        self.broadcast_update(
            "runtime.resumed_all",
            json!({ "resumedTaskIds": resumed }),
        );
        json!({
            "ok": true,
            "resumedTaskIds": resumed,
            "count": resumed.len(),
        })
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
        self.store
            .append(&self.store.journal_path(task_id), "task.updated", upd)?;

        let steer_directive = format!(
            "[用户 Steer 转向指令 · 立即生效]\n用户在任务执行中途发来新的纠偏/转向要求：\n{corrected_directive}\n\n你必须立即：\n1. 停止此前与新要求冲突的探索、工具调用或执行路径（严禁忽略本次用户输入继续跑旧步骤）；\n2. 优先调用 `plan.update` 按新要求重写或调整后续执行计划；\n3. 按更新后的计划重新推理并执行。"
        );
        let mut inp = BTreeMap::new();
        inp.insert("text".into(), Value::String(steer_directive));
        inp.insert("rawUserText".into(), Value::String(corrected_directive.to_string()));
        inp.insert("isSteer".into(), Value::Bool(true));
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(&images) {
                inp.insert("images".into(), v);
            }
        }
        self.store
            .append(&self.store.journal_path(task_id), "task.input", inp)?;

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let epoch = rebuilt.owner_epoch;
            let owner = rebuilt
                .agent_key
                .clone()
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.into());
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
                self.write_state().tasks.insert(task_id.to_string(), r2);
            }
        }
        let _ = self.waive_failed_depends_on(task_id, corrected_directive);
        self.enqueue(task_id)?;
        Ok(self.get_task(task_id).unwrap())
    }

    /// DAG `depends_on` + `writeScope` mutex + bottleneck-first two-level concurrency scheduler.
    pub(crate) fn drain_queue(self: &Arc<Self>) {
        if self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .startup_inference_gate
            .paused
        {
            return;
        }
        loop {
            let effective_max = self.effective_max_concurrency();
            let (next_task_id, failed_dep_blocks) = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if effective_max == 0 || st.active.len() >= effective_max || st.queue.is_empty() {
                    (None, Vec::new())
                } else {
                    let active_scopes: Vec<(Option<String>, Vec<String>)> = st
                        .active
                        .iter()
                        .filter_map(|aid| {
                            st.tasks
                                .get(aid)
                                .map(|t| (t.workspace_cwd.clone(), t.write_scope.clone()))
                        })
                        .collect();
                    let mut failed_dep_blocks: Vec<(String, Vec<String>, String)> = Vec::new();
                    let mut best: Option<(usize, usize)> = None; // (queue_idx, bottleneck_score)
                    for (idx, tid) in st.queue.iter().enumerate() {
                        let Some(snap) = st.tasks.get(tid) else {
                            continue;
                        };
                        let failed_deps: Vec<String> = snap
                            .depends_on
                            .iter()
                            .filter(|dep_id| {
                                st.tasks
                                    .get(*dep_id)
                                    .map(|d| matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped))
                                    .unwrap_or(true)
                            })
                            .cloned()
                            .collect();
                        if !failed_deps.is_empty() {
                            let owner = snap
                                .current_owner
                                .clone()
                                .or_else(|| snap.agent_key.clone())
                                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                            failed_dep_blocks.push((tid.clone(), failed_deps, owner));
                            continue;
                        }
                        let deps_ok = snap.depends_on.iter().all(|dep_id| {
                            st.tasks
                                .get(dep_id)
                                .map(|d| matches!(d.status, TaskStatus::Succeeded | TaskStatus::ReadyForReview))
                                .unwrap_or(false)
                        });
                        if !deps_ok {
                            continue;
                        }
                        if active_scopes.iter().any(|(acwd, s)| {
                            ha_operators::dag_sched_op::write_scopes_conflict_in_workspaces(
                                snap.workspace_cwd.as_deref(),
                                &snap.write_scope,
                                acwd.as_deref(),
                                s,
                            )
                        }) {
                            continue;
                        }
                        // Strict Single-Runtime Law: CEO, Project Explicit, and Memory agents MUST
                        // run at most 1 active runtime at a time (FIFO serialized). ONLY Implicit
                        // orchestration agents (`:implicit`) may run concurrent runtimes.
                        // If a queued Executing task has `agent_key = :implicit` and no pending
                        // approval, treat it as an Implicit executor even if a stale approval
                        // handoff left `current_owner = :explicit`.
                        let is_resumed_implicit_exec = snap.stage != Some(TaskStage::Closed)
                            && snap.pending_approval.is_none()
                            && snap
                                .agent_key
                                .as_deref()
                                .map(|ak| ha_types::ConsoleAgentRole::from_agent_key(ak) == ha_types::ConsoleAgentRole::Implicit)
                                .unwrap_or(false);
                        let eff_holder = if is_resumed_implicit_exec {
                            snap.agent_key.as_deref().unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
                        } else {
                            snap.current_owner
                                .as_deref()
                                .filter(|o| !o.trim().is_empty() && *o != "user")
                                .or(snap.agent_key.as_deref())
                                .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
                        };
                        let eff_role = ha_types::ConsoleAgentRole::from_agent_key(eff_holder);
                        if !matches!(eff_role, ha_types::ConsoleAgentRole::Implicit) {
                            let same_agent_busy = st.active.iter().any(|aid| {
                                st.tasks
                                    .get(aid)
                                    .map(|at| {
                                        let a_holder = at
                                            .current_owner
                                            .as_deref()
                                            .filter(|o| !o.trim().is_empty() && *o != "user")
                                            .or(at.agent_key.as_deref())
                                            .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                                        a_holder == eff_holder
                                    })
                                    .unwrap_or(false)
                            });
                            if same_agent_busy {
                                continue;
                            }
                        }
                        if let Some(pid) = snap.project_id.as_deref() {
                            // Separate the 8-slot Implicit Main Session cap (`subagent_role.is_none()`)
                            // from parallel Sub-Agent execution (`subagent_role.is_some()`):
                            // an Implicit Agent holds at most 8 live main orchestration sessions per
                            // project, while each session may freely fan out concurrent Sub-Agents!
                            if eff_role == ha_types::ConsoleAgentRole::Implicit
                                && snap.subagent_role.is_none()
                            {
                                let implicit_main_busy = st
                                    .active
                                    .iter()
                                    .filter(|aid| {
                                        st.tasks
                                            .get(*aid)
                                            .map(|t| {
                                                t.project_id.as_deref() == Some(pid)
                                                    && t.subagent_role.is_none()
                                                    && t.agent_key
                                                        .as_deref()
                                                        .map(ha_types::ConsoleAgentRole::from_agent_key)
                                                        == Some(ha_types::ConsoleAgentRole::Implicit)
                                            })
                                            .unwrap_or(false)
                                    })
                                    .count();
                                if implicit_main_busy >= Self::MAX_LIVE_IMPLICIT_SESSIONS_PER_PROJECT {
                                    continue;
                                }
                            } else if snap.subagent_role.is_some() {
                                let proj_cfg = st
                                    .project_overrides
                                    .get(pid)
                                    .or_else(|| self.config.project_concurrency.get(pid));
                                let high_c = proj_cfg
                                    .map(|c| c.high_concurrency)
                                    .unwrap_or(self.config.default_project_high_concurrency);
                                let max_c = proj_cfg
                                    .map(|c| c.max_concurrency)
                                    .unwrap_or(self.config.default_project_max_concurrency)
                                    .clamp(1, self.config.max_concurrent_tasks);
                                let proj_limit = if high_c { max_c } else { 1 };
                                let proj_sub_busy = st
                                    .active
                                    .iter()
                                    .filter(|aid| {
                                        st.tasks
                                            .get(*aid)
                                            .map(|t| {
                                                t.project_id.as_deref() == Some(pid)
                                                    && t.subagent_role.is_some()
                                            })
                                            .unwrap_or(false)
                                    })
                                    .count();
                                if proj_sub_busy >= proj_limit {
                                    continue;
                                }
                            }
                        }
                        let score = ha_operators::dag_sched_op::bottleneck_score(tid, &st.tasks);
                        if best.map(|(_, s)| score > s).unwrap_or(true) {
                            best = Some((idx, score));
                        }
                    }
                    let picked = best.and_then(|(i, _)| {
                        let tid = st.queue.remove(i)?;
                        st.active.insert(tid.clone());
                        Some(tid)
                    });
                    (picked, failed_dep_blocks)
                }
            };
            for (blocked_tid, failed_deps, owner) in failed_dep_blocks {
                let reason = format!(
                    "上游依赖任务已失败或停止（{}），当前下游任务自动阻塞待派发者决定重试、跳过或关闭",
                    failed_deps.join(", ")
                );
                let _ = self.escalate_task_blocked(
                    &blocked_tid,
                    ha_types::ApprovalKind::Feedback,
                    &reason,
                    &owner,
                );
                self.notify_dag_reevaluation(&blocked_tid, "upstream_dep_failed");
            }
            let Some(tid) = next_task_id else { break };
            let done_notify = Arc::new(Notify::new());
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.done_notifies.insert(tid.clone(), Arc::clone(&done_notify));
            }
            let rt = Arc::clone(self);
            tokio::spawn(async move {
                let guard = ActiveTaskGuard {
                    rt: Arc::clone(&rt),
                    task_id: tid.clone(),
                    done: done_notify,
                };
                rt.run_task(&tid).await;
                drop(guard);
                rt.notify_dag_reevaluation(&tid, "task_completed");
                let _ = rt.inspect_task_anomalies();
                rt.drain_queue();
            });
        }
    }

    fn save_patrol_subscriptions(&self) {
        let active_subs: Vec<PatrolSubscription> = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_subscriptions
            .values()
            .filter(|s| s.active)
            .cloned()
            .collect();
        if let Ok(json) = serde_json::to_string_pretty(&active_subs) {
            let _ = write_file_atomic(&self.config.data_root.join("patrol-subscriptions.json"), &json);
        }
    }

    /// Returns `true` when `agent_key` is actively executing or queued for inference
    /// (request / response / tool execution). Waiting on a built-in timer is NOT busy.
    pub fn is_agent_busy(&self, agent_key: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.tasks.values().any(|t| {
            if t.archived || t.stage == Some(TaskStage::Closed) {
                return false;
            }
            let owned = t.agent_key.as_deref() == Some(agent_key)
                || t.current_owner.as_deref() == Some(agent_key);
            if !owned {
                return false;
            }
            if st.active.contains(&t.task_id) || st.queue.iter().any(|q| q == &t.task_id) {
                return true;
            }
            let waiting_on_timer = st
                .pending_timers
                .values()
                .any(|tmr| tmr.task_id.as_deref() == Some(t.task_id.as_str()));
            if waiting_on_timer {
                return false;
            }
            matches!(t.status, TaskStatus::Running | TaskStatus::Queued)
        })
    }

    /// Attempts to deliver a single patrol tick for `sid`.
    /// Strictly defers without sending (`DeferredBusy`) while the subscriber agent is busy.
    pub fn try_dispatch_patrol_tick(self: &Arc<Self>, sid: &str) -> PatrolTickOutcome {
        let sub_opt = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_subscriptions
            .get(sid)
            .filter(|s| s.active)
            .cloned();
        let Some(active_sub) = sub_opt else {
            return PatrolTickOutcome::Inactive;
        };
        if self.is_agent_busy(&active_sub.subscriber_agent) {
            return PatrolTickOutcome::DeferredBusy;
        }
        let report = self.inspect_task_anomalies();
        let summary = format!(
            "[主动巡航订阅 {} 报告] 监控原因：{}；当前状态检查结果：{}",
            active_sub.subscription_id, active_sub.reason, report
        );
        let _ = self.send_agent_comm(
            "patrol-subscription",
            &active_sub.subscriber_agent,
            "巡航订阅状态报告",
            &summary,
        );
        PatrolTickOutcome::Sent
    }

    fn spawn_patrol_loop(self: &Arc<Self>, sid: String, clamped_secs: u64) {
        if tokio::runtime::Handle::try_current().is_ok() {
            let rt = Arc::clone(self);
            let defer_secs = (clamped_secs / 4).clamp(5, 30);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(clamped_secs)).await;
                    loop {
                        match rt.try_dispatch_patrol_tick(&sid) {
                            PatrolTickOutcome::Inactive => return,
                            PatrolTickOutcome::Sent => break,
                            PatrolTickOutcome::DeferredBusy => {
                                tokio::time::sleep(std::time::Duration::from_secs(defer_secs)).await;
                            }
                        }
                    }
                }
            });
        }
    }

    /// Returns `true` if `task_id` currently has an active built-in timer scheduled.
    /// Allows a ticket-holding non-explicit agent to cleanly pause inference until timer wakeup.
    /// Resolves the immutable root origin anchor (original user request or root Ticket)
    /// for any task in a hierarchy so Planner, Reviewer, and `task.update` always align
    /// against the original user intent without scope drift.
    pub fn resolve_origin_anchor_for_task(&self, task_id: &str) -> Option<String> {
        let (root_task_id, root_project_id, root_title, root_directive, ticket_id) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut cur_id = task_id.to_string();
            let mut seen = HashSet::new();
            let mut root_snap = st.tasks.get(&cur_id)?;
            for _ in 0..12 {
                if !seen.insert(cur_id.clone()) {
                    break;
                }
                let Some(parent_id) = root_snap.parent_task_id.as_deref() else {
                    break;
                };
                if let Some(parent_snap) = st.tasks.get(parent_id) {
                    cur_id = parent_id.to_string();
                    root_snap = parent_snap;
                } else {
                    break;
                }
            }
            let tid = root_snap
                .ticket_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            (
                root_snap.task_id.clone(),
                root_snap.project_id.clone(),
                root_snap.title.trim().to_string(),
                root_snap.directive.trim().to_string(),
                tid,
            )
        };
        let (anchor_title, anchor_body) = if let Some(ref tid) = ticket_id {
            if let Some(tkt) = self
                .list_structured_tickets(root_project_id.as_deref())
                .into_iter()
                .chain(self.list_structured_tickets(None))
                .find(|t| t.ticket_id == *tid)
            {
                (
                    tkt.title.trim().to_string(),
                    tkt.description.trim().to_string(),
                )
            } else {
                (root_title, root_directive)
            }
        } else {
            (root_title, root_directive)
        };
        if anchor_title.is_empty() && anchor_body.is_empty() {
            return None;
        }
        let body_clipped: String = anchor_body.chars().take(600).collect();
        Some(format!(
            "[原始需求锚点 · Origin Anchor | rootTask={} | ticket={}]\n原始标题：{}\n原始需求：{}",
            root_task_id,
            ticket_id.as_deref().unwrap_or("无"),
            anchor_title,
            body_clipped,
        ))
    }

    pub fn has_pending_timer(&self, task_id: &str) -> bool {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .pending_timers
            .values()
            .any(|tmr| tmr.task_id.as_deref() == Some(task_id))
    }

    fn save_pending_timers(&self) {
        let items: Vec<TimerScheduleRecord> = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .pending_timers
            .values()
            .cloned()
            .collect();
        if let Ok(json) = serde_json::to_string_pretty(&items) {
            let _ = write_file_atomic(&self.config.data_root.join("pending-timers.json"), &json);
        }
    }

    pub(crate) fn restore_pending_timers(self: &Arc<Self>) {
        let path = self.config.data_root.join("pending-timers.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(items) = serde_json::from_str::<Vec<TimerScheduleRecord>>(&raw) else {
            return;
        };
        let now = chrono::Utc::now();
        for rec in items {
            let remaining_secs = chrono::DateTime::parse_from_rfc3339(&rec.fire_at)
                .ok()
                .map(|dt| {
                    dt.with_timezone(&chrono::Utc)
                        .signed_duration_since(now)
                        .num_seconds()
                        .max(1) as u64
                })
                .unwrap_or(1);
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .pending_timers
                .insert(rec.timer_id.clone(), rec.clone());
            self.spawn_timer_task(rec, remaining_secs);
        }
    }

    fn spawn_timer_task(self: &Arc<Self>, rec: TimerScheduleRecord, wait_secs: u64) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
            // If this timer was replaced/cancelled by a newer schedule_timer call, exit cleanly.
            let still_registered = rt
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .pending_timers
                .contains_key(&rec.timer_id);
            if !still_registered {
                return;
            }
            // If the bound task is already closed/archived, retire the timer without spurious wakeup.
            if let Some(ref tid) = rec.task_id {
                let already_done = {
                    let st = rt.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks
                        .get(tid)
                        .map(|t| t.archived || t.stage == Some(TaskStage::Closed))
                        .unwrap_or(true)
                };
                if already_done {
                    {
                        let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                        st.pending_timers.remove(&rec.timer_id);
                    }
                    rt.save_pending_timers();
                    return;
                }
            }
            while rt.is_agent_busy(&rec.holder_agent) {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                let still_alive = rt
                    .state
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_timers
                    .contains_key(&rec.timer_id);
                if !still_alive {
                    return;
                }
            }
            let notice = format!(
                "[内置定时器唤醒 {}] 定时等待（{} 秒）已到期。等待原因：{}。请立即继续推进任务。",
                rec.timer_id, rec.delay_secs, rec.reason
            );
            let _ = rt.send_agent_comm(
                "timer-wakeup",
                &rec.holder_agent,
                "内置定时器到期唤醒",
                &notice,
            );
            if let Some(ref tid) = rec.task_id {
                let should_wake = {
                    let st = rt.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.get(tid).map(|t| {
                        !t.archived
                            && t.stage != Some(TaskStage::Closed)
                            && !st.active.contains(tid)
                            && !st.queue.iter().any(|q| q == tid)
                    })
                }
                .unwrap_or(false);
                if should_wake {
                    // Append wake notice as `task.input` — NEVER overwrite the task's original `directive`.
                    let mut inp = BTreeMap::new();
                    inp.insert("text".into(), Value::String(notice.clone()));
                    let _ = rt.store.append(&rt.store.journal_path(tid), "task.input", inp);
                    let mut upd = BTreeMap::new();
                    upd.insert(
                        "progressNote".into(),
                        Value::String(format!("内置定时器 {} 到期唤醒", rec.timer_id)),
                    );
                    let _ = rt.store.append(&rt.store.journal_path(tid), "task.updated", upd);
                    if let Some(rebuilt) = rt.store.rebuild_task_snapshot(tid) {
                        rt.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(tid.clone(), rebuilt);
                    }
                    let _ = rt.enqueue(tid);
                }
            }
            // Remove timer from persistent store only AFTER wakeup delivery succeeds
            // so a crash during busy-deferral never loses the timer.
            {
                let mut st = rt.state.write().unwrap_or_else(|e| e.into_inner());
                st.pending_timers.remove(&rec.timer_id);
            }
            rt.save_pending_timers();
            rt.broadcast_update(
                "timer.fired",
                json!({
                    "timerId": rec.timer_id,
                    "holderAgent": rec.holder_agent,
                    "taskId": rec.task_id,
                }),
            );
        });
    }

    /// Built-in one-shot timer wakeup (replaces shell `sleep` for waits > 2 minutes).
    /// Persists across restarts and respects busy-deferral (busy -> defer until idle).
    pub fn schedule_timer(
        self: &Arc<Self>,
        holder_agent: &str,
        task_id: Option<String>,
        delay_secs: u64,
        reason: &str,
    ) -> TimerScheduleRecord {
        let clamped_secs = delay_secs.clamp(5, 86_400);
        let timer_id = format!("tmr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let fire_at = (chrono::Utc::now() + chrono::Duration::seconds(clamped_secs as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let rec = TimerScheduleRecord {
            timer_id: timer_id.clone(),
            holder_agent: holder_agent.to_string(),
            task_id: task_id.clone(),
            delay_secs: clamped_secs,
            reason: reason.to_string(),
            fire_at,
        };
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            // Deduplicate: replace any older pending timer for the same (holder_agent, task_id)
            // so timers never stack up and fight with task dispatch.
            st.pending_timers.retain(|_, existing| {
                !(existing.holder_agent == holder_agent && existing.task_id == task_id)
            });
            st.pending_timers.insert(timer_id, rec.clone());
        }
        self.save_pending_timers();
        self.spawn_timer_task(rec.clone(), clamped_secs);
        rec
    }

    /// Returns the timestamp of the latest REAL progress entry in `tid`'s journal
    /// (excluding framework `task.stall_self_wake` nudges so self-wakes never fake progress).
    fn last_real_progress_timestamp(
        &self,
        tid: &str,
        fallback_updated_at: &str,
    ) -> Option<(chrono::DateTime<chrono::Utc>, String)> {
        let entries = self.store.replay(&self.store.journal_path(tid));
        if let Some(ts_str) = entries
            .iter()
            .rev()
            .find(|e| !matches!(e.kind.as_str(), "task.stall_self_wake" | "task.queued"))
            .map(|e| e.ts.as_str())
        {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts_str) {
                return Some((dt.with_timezone(&chrono::Utc), ts_str.to_string()));
            }
        }
        chrono::DateTime::parse_from_rfc3339(fallback_updated_at)
            .ok()
            .map(|dt| (dt.with_timezone(&chrono::Utc), fallback_updated_at.to_string()))
    }

    /// Framework-level active subagent stall detector (zero LLM tokens, no patrol required).
    /// Max tolerated Running period without real progress is 5 minutes (300s).
    pub fn detect_stalled_active_tasks(
        self: &Arc<Self>,
        stall_threshold_secs: u64,
    ) -> Vec<String> {
        self.detect_stalled_active_tasks_at(stall_threshold_secs, chrono::Utc::now())
    }

    /// Deterministic real-progress stall detector parameterized by `now` for zero-sleep verification.
    /// Checks actual journal progress (excluding `task.stall_self_wake`). Resets stall strike count
    /// whenever real progress advances; otherwise performs Tier 1 self-wake (attempts 1..2) before
    /// Tier 2 escalation to parent/dispatcher (attempt >= 3).
    pub fn detect_stalled_active_tasks_at(
        self: &Arc<Self>,
        stall_threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        let candidates: Vec<(String, String, Option<String>, Option<String>, String, String)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter_map(|t| {
                    if t.archived || t.stage == Some(TaskStage::Closed) {
                        return None;
                    }
                    let is_active_running =
                        st.active.contains(&t.task_id) || t.status == TaskStatus::Running;
                    if !is_active_running {
                        return None;
                    }
                    let waiting_on_timer = !st.active.contains(&t.task_id)
                        && st
                            .pending_timers
                            .values()
                            .any(|tmr| tmr.task_id.as_deref() == Some(t.task_id.as_str()));
                    if waiting_on_timer {
                        return None;
                    }
                    let holder = t
                        .current_owner
                        .clone()
                        .or_else(|| t.agent_key.clone())
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    Some((
                        t.task_id.clone(),
                        holder,
                        t.creator_id.clone(),
                        t.parent_task_id.clone(),
                        t.title.clone(),
                        t.updated_at.clone(),
                    ))
                })
                .collect()
        };

        let mut stalled = Vec::new();
        for (tid, holder, creator_opt, parent_tid_opt, title, fallback_updated_at) in candidates {
            let Some((last_dt, last_ts)) = self.last_real_progress_timestamp(&tid, &fallback_updated_at) else {
                continue;
            };
            let idle_secs = now.signed_duration_since(last_dt).num_seconds();
            let progress_key = format!("stall-last-progress:{tid}");
            let count_key = format!("stall-count:{tid}");
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                let prev_ts = st.patrol_woken_parents.get(&progress_key).cloned();
                if prev_ts.as_deref() != Some(last_ts.as_str()) {
                    st.patrol_woken_parents.insert(progress_key, last_ts.clone());
                    if prev_ts.is_some() {
                        // Real progress advanced -> reset consecutive stall strike count!
                        st.patrol_woken_parents.remove(&count_key);
                    }
                }
            }
            if idle_secs >= stall_threshold_secs as i64 {
                stalled.push((tid, holder, creator_opt, parent_tid_opt, title, idle_secs, last_ts));
            }
        }

        let mut alerted = Vec::new();
        for (tid, holder, creator_opt, parent_tid_opt, title, idle_secs, updated_at) in stalled {
            let count_key = format!("stall-count:{tid}");
            let escalated_key = format!("stall-escalated:{tid}:{updated_at}");
            let attempt: u32 = {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if st.patrol_woken_parents.get(&escalated_key).is_some() {
                    continue;
                }
                let prev = st
                    .patrol_woken_parents
                    .get(&count_key)
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0);
                let next = prev + 1;
                st.patrol_woken_parents
                    .insert(count_key.clone(), next.to_string());
                if next >= 3 {
                    st.patrol_woken_parents
                        .insert(escalated_key, "escalated".into());
                }
                next
            };

            if attempt < 3 {
                // Tier 1 (attempts 1..2): wake the stalled task ITSELF first without disturbing parent.
                // Logged as `task.stall_self_wake` so it does NOT falsely count as real progress.
                let self_nudge = format!(
                    "[框架自愈唤醒 第 {attempt}/2 次] 当前任务「{title}」（{tid}）已停滞 {idle_secs} 秒无真实进展（最长容许 5 分钟）。请立即检查当前执行状态并继续推进，若遇到外部阻塞请按合同回报派发方。"
                );
                let mut upd = BTreeMap::new();
                upd.insert("directive".into(), Value::String(self_nudge.clone()));
                upd.insert("attempt".into(), Value::from(attempt as u64));
                upd.insert(
                    "progressNote".into(),
                    Value::String(format!("停滞 {idle_secs} 秒无真实进展，框架已发起第 {attempt} 次自愈唤醒")),
                );
                let _ = self
                    .store
                    .append(&self.store.journal_path(&tid), "task.stall_self_wake", upd);
                let _ = self.enqueue(&tid);
                self.broadcast_update(
                    "task.stall_self_wake",
                    json!({
                        "taskId": tid,
                        "attempt": attempt,
                        "idleSecs": idle_secs,
                    }),
                );
                alerted.push(tid);
                continue;
            }

            // Tier 2 (attempt >= 3): consecutive self-wakes failed -> escalate to parent/dispatcher.
            let notice = format!(
                "[框架卡死升级告警 · 连续自唤醒失败] 子任务「{title}」（{tid}）已停滞 {idle_secs} 秒且连续 {attempt} 次自愈唤醒均无进展。请派发方立即介入，决定调用 task.stop 终止并重派，或切换其他 Provider 重试。"
            );
            let mut parent_agent_opt = creator_opt
                .clone()
                .filter(|c| !c.trim().is_empty() && c != "user" && c != &holder);
            if parent_agent_opt.is_none() {
                if let Some(ref pid) = parent_tid_opt {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    if let Some(pt) = st.tasks.get(pid) {
                        parent_agent_opt = pt
                            .current_owner
                            .clone()
                            .or_else(|| pt.agent_key.clone())
                            .filter(|a| a != "user");
                    }
                }
            }
            let target_agent = parent_agent_opt.unwrap_or_else(|| holder.clone());
            let _ = self.send_agent_comm(
                "framework-monitor",
                &target_agent,
                "子任务连续卡死升级通知",
                &notice,
            );
            self.broadcast_update(
                "task.stalled",
                json!({
                    "taskId": tid,
                    "parentTaskId": parent_tid_opt,
                    "targetAgent": target_agent,
                    "idleSecs": idle_secs,
                    "attempts": attempt,
                }),
            );

            // If the parent task exists and is currently idle, wake it immediately so it can act.
            let mut woke_parent = false;
            if let Some(ref pid) = parent_tid_opt {
                let should_wake_parent = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.get(pid).map(|p| {
                        !p.archived
                            && p.stage != Some(TaskStage::Closed)
                            && !st.active.contains(pid)
                            && !st.queue.iter().any(|q| q == pid)
                    })
                }
                .unwrap_or(false);
                if should_wake_parent {
                    let mut upd = BTreeMap::new();
                    upd.insert("directive".into(), Value::String(notice.clone()));
                    upd.insert("stage".into(), Value::String("executing".into()));
                    upd.insert(
                        "progressNote".into(),
                        Value::String(format!("子任务 {tid} 连续自唤醒失败，框架已升级唤醒父级处理")),
                    );
                    let _ = self.store.append(&self.store.journal_path(pid), "task.updated", upd);
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(pid) {
                        self.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(pid.clone(), rebuilt);
                    }
                    let _ = self.enqueue(pid);
                    woke_parent = true;
                }
            }
            if !woke_parent {
                let snap_for_hub = {
                    self.state
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .tasks
                        .get(&tid)
                        .cloned()
                };
                if let Some(snap_for_hub) = snap_for_hub {
                    let hub = self.resolve_registered_explicit_hub(&snap_for_hub);
                    if hub != holder {
                        let _ = self.send_agent_comm(
                            "framework-monitor",
                            &hub,
                            "卡死任务兜底责任人唤醒",
                            &notice,
                        );
                        self.wake_explicit_hub_for_lifecycle(&hub, snap_for_hub.project_id.as_deref(), &notice);
                    }
                }
            }

            alerted.push(tid);
        }
        alerted
    }

    fn wake_explicit_hub_for_lifecycle(
        self: &Arc<Self>,
        hub_agent: &str,
        project_id: Option<&str>,
        notice: &str,
    ) {
        // Canonicalize `hub_agent`: NEVER spawn a local task keyed by `remote:...`.
        let canonical_hub = if hub_agent.starts_with("remote:") {
            project_id
                .filter(|p| !p.trim().is_empty() && *p != ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                .map(ha_types::default_explicit_agent_for_project)
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string())
        } else {
            hub_agent.to_string()
        };
        let existing_main = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let found = st
                .tasks
                .values()
                .filter(|t| !t.archived && t.agent_key.as_deref() == Some(canonical_hub.as_str()))
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|t| t.task_id.clone());
            if let Some(ref tid) = found {
                if st.active.contains(tid) {
                    let mut inp = BTreeMap::new();
                    inp.insert("text".into(), Value::String(format!("[生命周期守护唤醒]\n{notice}")));
                    let _ = self.store.append(&self.store.journal_path(tid), "task.input", inp);
                    st.pending_requeue.insert(tid.clone());
                    return;
                }
            }
            found
        };
        if let Some(tid) = existing_main {
            let mut inp = BTreeMap::new();
            inp.insert("text".into(), Value::String(format!("[生命周期守护唤醒]\n{notice}")));
            let _ = self.store.append(&self.store.journal_path(&tid), "task.input", inp);
            let mut upd = BTreeMap::new();
            upd.insert("stage".into(), Value::String("executing".into()));
            upd.insert("progressNote".into(), Value::String("框架生命周期守护唤醒责任人".into()));
            let _ = self.store.append(&self.store.journal_path(&tid), "task.updated", upd);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&tid) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(tid.clone(), rebuilt);
            }
            let _ = self.enqueue(&tid);
        } else {
            let _ = self.create_task(
                TaskCreateInput {
                    title: "[生命周期守护唤醒]".into(),
                    directive: notice.to_string(),
                    project_id: project_id.map(ToString::to_string),
                    agent_key: Some(canonical_hub.clone()),
                    initial_owner: Some(canonical_hub),
                    creator_id: Some("framework-monitor".into()),
                    ..TaskCreateInput::default()
                },
                true,
            );
        }
    }

    /// Full-lifecycle zombie watchdog covering non-Running states (`Blocked`, `ReadyForReview`, `Queued`).
    /// Guarantees every live task has a live responsible owner that is woken automatically so no task
    /// can silently stall or become an unmonitored orphan.
    pub fn detect_zombie_lifecycle_tasks(self: &Arc<Self>, threshold_secs: u64) -> Vec<String> {
        self.detect_zombie_lifecycle_tasks_at(threshold_secs, chrono::Utc::now())
    }

    pub fn detect_zombie_lifecycle_tasks_at(
        self: &Arc<Self>,
        threshold_secs: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<String> {
        if self.get_startup_inference_gate().paused {
            return Vec::new();
        }
        let snapshot_list: Vec<(TaskSnapshot, bool, bool)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| !t.archived && t.stage != Some(TaskStage::Closed))
                .filter(|t| {
                    matches!(
                        t.status,
                        TaskStatus::Blocked | TaskStatus::ReadyForReview | TaskStatus::Queued
                    )
                })
                .map(|t| {
                    let in_active = st.active.contains(&t.task_id);
                    let in_queue = st.queue.iter().any(|q| q == &t.task_id);
                    (t.clone(), in_active, in_queue)
                })
                .collect()
        };

        let mut recovered = Vec::new();
        for (snap, in_active, in_queue) in snapshot_list {
            if in_active {
                continue;
            }
            let Ok(updated_dt) = chrono::DateTime::parse_from_rfc3339(&snap.updated_at) else {
                continue;
            };
            let idle_secs = now
                .signed_duration_since(updated_dt.with_timezone(&chrono::Utc))
                .num_seconds();
            if idle_secs < threshold_secs as i64 {
                continue;
            }
            let tid = snap.task_id.clone();
            match snap.status {
                TaskStatus::Blocked => {
                    // Only auto-wake Manager for internal Blocked tasks (not human-only WaitingUser).
                    if snap.pending_approval.as_ref().map(|a| a.requires_human).unwrap_or(false) {
                        continue;
                    }
                    let dedup_key = format!("zombie-blocked:{tid}:{}", snap.updated_at);
                    {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        if st.patrol_woken_parents.contains_key(&dedup_key) {
                            continue;
                        }
                        st.patrol_woken_parents.insert(dedup_key, "woken".into());
                    }
                    let owner = snap
                        .current_owner
                        .as_deref()
                        .filter(|o| {
                            matches!(
                                ha_types::ConsoleAgentRole::from_agent_key(o),
                                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                            )
                        })
                        .map(ToString::to_string)
                        .unwrap_or_else(|| self.resolve_registered_explicit_hub(&snap));
                    let notice = format!(
                        "[生命周期守护 · 待裁决唤醒] 任务「{}」（{tid}）已在 Blocked 状态滞留 {idle_secs} 秒等待裁决。请按正规工程与架构规范立即审核并通过 approval.approve / approval.reject / task.close 推进。",
                        snap.title
                    );
                    let _ = self.send_agent_comm("framework-monitor", &owner, "待裁决任务超时提醒", &notice);
                    self.wake_explicit_hub_for_lifecycle(&owner, snap.project_id.as_deref(), &notice);
                    recovered.push(tid);
                }
                TaskStatus::ReadyForReview => {
                    let dedup_key = format!("zombie-rfr:{tid}:{}", snap.updated_at);
                    {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        if st.patrol_woken_parents.contains_key(&dedup_key) {
                            continue;
                        }
                        st.patrol_woken_parents.insert(dedup_key, "woken".into());
                    }
                    let parent_alive = snap.parent_task_id.as_deref().and_then(|pid| {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks.get(pid).and_then(|p| {
                            if !p.archived && p.stage != Some(TaskStage::Closed) {
                                Some(pid.to_string())
                            } else {
                                None
                            }
                        })
                    });
                    let notice = format!(
                        "[生命周期守护 · 待验收未收口] 子任务「{}」（{tid}）已处于 ReadyForReview 达 {idle_secs} 秒尚未收口。请立即验收结果并调用 task.close 收口。",
                        snap.title
                    );
                    if let Some(pid) = parent_alive {
                        let mut upd = BTreeMap::new();
                        upd.insert("directive".into(), Value::String(notice));
                        upd.insert("stage".into(), Value::String("executing".into()));
                        let _ = self.store.append(&self.store.journal_path(&pid), "task.updated", upd);
                        if let Some(rebuilt) = self.store.rebuild_task_snapshot(&pid) {
                            self.state
                                .write()
                                .unwrap_or_else(|e| e.into_inner())
                                .tasks
                                .insert(pid.clone(), rebuilt);
                        }
                        let _ = self.enqueue(&pid);
                    } else {
                        let hub = self.resolve_registered_explicit_hub(&snap);
                        let _ = self.send_agent_comm("framework-monitor", &hub, "孤儿待验收子任务收口提醒", &notice);
                        self.wake_explicit_hub_for_lifecycle(&hub, snap.project_id.as_deref(), &notice);
                    }
                    recovered.push(tid);
                }
                TaskStatus::Queued => {
                    let failed_deps: Vec<String> = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        snap.depends_on
                            .iter()
                            .filter(|dep| {
                                st.tasks
                                    .get(*dep)
                                    .map(|d| matches!(d.status, TaskStatus::Failed | TaskStatus::Stopped))
                                    .unwrap_or(false)
                            })
                            .cloned()
                            .collect()
                    };
                    if !failed_deps.is_empty() {
                        let dedup_key = format!("zombie-queued-dep:{tid}:{}", snap.updated_at);
                        {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            if st.patrol_woken_parents.contains_key(&dedup_key) {
                                continue;
                            }
                            st.patrol_woken_parents.insert(dedup_key, "woken".into());
                        }
                        let hub = self.resolve_registered_explicit_hub(&snap);
                        let notice = format!(
                            "[生命周期守护 · 依赖失败阻塞] 排队任务「{}」（{tid}）前置依赖 {:?} 已失败/取消，滞留 {idle_secs} 秒。请裁决重试上游、改派或关闭。",
                            snap.title, failed_deps
                        );
                        let _ = self.send_agent_comm("framework-monitor", &hub, "排队任务依赖失败提醒", &notice);
                        self.wake_explicit_hub_for_lifecycle(&hub, snap.project_id.as_deref(), &notice);
                        recovered.push(tid);
                    } else if !in_queue {
                        let _ = self.enqueue(&tid);
                        recovered.push(tid);
                    }
                }
                _ => {}
            }
        }
        recovered
    }

    pub(crate) fn spawn_subagent_stall_watchdog(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let threshold_secs = std::env::var("HA_SUBAGENT_STALL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(300)
            .max(30);
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            interval.tick().await;
            loop {
                interval.tick().await;
                let _ = rt.detect_stalled_active_tasks(threshold_secs);
                let _ = rt.detect_zombie_lifecycle_tasks(threshold_secs);
                let _ = rt.inspect_task_anomalies();
            }
        });
    }

    pub(crate) fn restore_patrol_subscriptions(self: &Arc<Self>) {
        let path = self.config.data_root.join("patrol-subscriptions.json");
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(subs) = serde_json::from_str::<Vec<PatrolSubscription>>(&raw) else {
            return;
        };
        for sub in subs {
            if !sub.active {
                continue;
            }
            let sid = sub.subscription_id.clone();
            let secs = sub.interval_secs.clamp(15, 3600);
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .patrol_subscriptions
                .insert(sid.clone(), sub);
            self.spawn_patrol_loop(sid, secs);
        }
    }

    /// Agent-initiated periodic patrol subscription (active subscribe / active unsubscribe).
    pub fn subscribe_patrol(
        self: &Arc<Self>,
        subscriber_agent: &str,
        interval_secs: u64,
        task_ids: Vec<String>,
        reason: &str,
    ) -> PatrolSubscription {
        let clamped_secs = interval_secs.clamp(15, 3600);
        let sub_id = format!("patrol-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let sub = PatrolSubscription {
            subscription_id: sub_id.clone(),
            subscriber_agent: subscriber_agent.to_string(),
            interval_secs: clamped_secs,
            task_ids,
            reason: reason.to_string(),
            active: true,
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        };
        self.state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_subscriptions
            .insert(sub_id.clone(), sub.clone());
        self.save_patrol_subscriptions();
        self.spawn_patrol_loop(sub_id, clamped_secs);
        sub
    }

    pub fn unsubscribe_patrol(&self, subscription_id: &str) -> bool {
        let changed = if let Some(sub) = self
            .state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_subscriptions
            .get_mut(subscription_id)
        {
            sub.active = false;
            true
        } else {
            false
        };
        if changed {
            self.save_patrol_subscriptions();
        }
        changed
    }

    pub fn list_patrol_subscriptions(&self) -> Vec<PatrolSubscription> {
        self.state
            .read()
            .unwrap()
            .patrol_subscriptions
            .values()
            .filter(|s| s.active)
            .cloned()
            .collect()
    }

    /// Framework state-anomaly & completion inspector:
    /// 1) Detects tasks whose persisted status is Running/Queued but not in live active/queue
    ///    and notifies their owner & dispatcher (does NOT blindly auto-mutate without agent awareness).
    /// 2) Detects parents whose dispatched child wave has all reached terminal state and notifies
    ///    the dispatcher once per wave so it never dead-waits.
    pub fn inspect_task_anomalies(self: &Arc<Self>) -> Value {
        let mut anomaly_ids: Vec<String> = Vec::new();
        let mut woken_parents: Vec<String> = Vec::new();

        // Phase 1: detect persisted Running/Queued tasks missing from live active/queue
        let orphans: Vec<(String, String, Option<String>, String)> = {
            let st = self.read_state();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(t.status, TaskStatus::Running | TaskStatus::Queued)
                        && !st.active.contains(&t.task_id)
                        && !st.queue.iter().any(|q| q == &t.task_id)
                })
                .map(|t| {
                    let holder = t
                        .current_owner
                        .clone()
                        .filter(|o| o != "user")
                        .or_else(|| t.agent_key.clone())
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    (t.task_id.clone(), holder, t.creator_id.clone(), t.title.clone())
                })
                .collect()
        };
        for (tid, holder, creator_opt, title) in orphans {
            let sig = format!("anomaly:{tid}");
            let already = self
                .state
                .read()
                .unwrap()
                .patrol_woken_parents
                .get(&sig)
                .is_some();
            if already {
                continue;
            }
            self.state
                .write()
                .unwrap()
                .patrol_woken_parents
                .insert(sig, "notified".into());
            let notice = format!(
                "[任务状态异常通知] 任务「{title}」（{tid}）持久化状态为运行/排队中，但当前不在活跃执行池。请由派发者检查后决定调用 task.resume 恢复或重新派发。"
            );
            let _ = self.send_agent_comm("framework-monitor", &holder, "任务状态异常通知", &notice);
            if let Some(creator) = creator_opt {
                if creator != holder {
                    let _ = self.send_agent_comm("framework-monitor", &creator, "派发任务状态异常通知", &notice);
                }
            }
            self.broadcast_update("task.state_anomaly", json!({ "taskId": tid, "reason": "missing_from_live_pool" }));
            anomaly_ids.push(tid);
        }

        // Phase 1.5: immediately notify parent whenever ANY individual child enters Stopped/Failed
        // (do NOT wait for all sibling tasks to finish before alerting the dispatcher).
        let abnormal_children: Vec<(String, String, String, TaskStatus, String)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter_map(|child| {
                    if child.archived || !matches!(child.status, TaskStatus::Stopped | TaskStatus::Failed) {
                        return None;
                    }
                    let pid = child.parent_task_id.as_ref()?;
                    let parent = st.tasks.get(pid)?;
                    if parent.archived || parent.stage == Some(TaskStage::Closed) {
                        return None;
                    }
                    let target_agent = parent
                        .current_owner
                        .clone()
                        .or_else(|| parent.agent_key.clone())
                        .filter(|a| a != "user")
                        .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
                    Some((
                        child.task_id.clone(),
                        pid.clone(),
                        target_agent,
                        child.status,
                        child.title.clone(),
                    ))
                })
                .collect()
        };
        for (cid, pid, target_agent, status, title) in abnormal_children {
            let sig = format!("child-abnormal:{cid}:{status:?}");
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if st.patrol_woken_parents.get(&sig).is_some() {
                    continue;
                }
                st.patrol_woken_parents.insert(sig, "notified".into());
            }
            let st_label = if status == TaskStatus::Stopped { "已停止" } else { "已失败" };
            let notice = format!(
                "[子任务异常通知 · 无需巡航] 子任务「{title}」（{cid}）已变为「{st_label}」。请父任务（{pid}）立即检查并决定调用 task.resume 恢复、重派替代子任务，或将其收口。"
            );
            let _ = self.send_agent_comm("framework-monitor", &target_agent, "子任务异常停止/失败通知", &notice);
            self.broadcast_update(
                "task.child_abnormal",
                json!({ "childTaskId": cid, "parentTaskId": pid, "status": status, "targetAgent": target_agent }),
            );
            anomaly_ids.push(cid);
        }

        // Phase 2: wake parents whose child wave has all finished (succeeded/failed/stopped/blocked)
        let mut active_requeue_parents: Vec<String> = Vec::new();
        let parent_candidates: Vec<(TaskSnapshot, Vec<TaskSnapshot>, String)> = {
            let st = self.read_state();
            let mut by_parent: HashMap<String, Vec<TaskSnapshot>> = HashMap::new();
            for t in st.tasks.values() {
                if t.archived {
                    continue;
                }
                if let Some(pid) = t.parent_task_id.as_ref() {
                    by_parent.entry(pid.clone()).or_default().push(t.clone());
                }
            }
            let mut out = Vec::new();
            for (pid, mut kids) in by_parent {
                let Some(parent) = st.tasks.get(&pid) else {
                    continue;
                };
                if parent.archived
                    || parent.stage == Some(TaskStage::Closed)
                    || matches!(
                        parent.status,
                        TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview
                    )
                {
                    continue;
                }
                let all_terminal = !kids.is_empty()
                    && kids.iter().all(|k| {
                        matches!(
                            k.status,
                            TaskStatus::Succeeded
                                | TaskStatus::ReadyForReview
                                | TaskStatus::Failed
                                | TaskStatus::Stopped
                                | TaskStatus::Blocked
                        )
                    });
                if !all_terminal {
                    continue;
                }
                if st.active.contains(&pid) {
                    // Parent is still active (likely about to enter Delegated Standby): mark
                    // `pending_requeue` so it wakes immediately after its current turn ends.
                    active_requeue_parents.push(pid.clone());
                    continue;
                }
                if st.queue.iter().any(|q| q == &pid) {
                    continue;
                }
                let newest_child_ts = kids
                    .iter()
                    .map(|k| k.updated_at.as_str())
                    .max()
                    .unwrap_or("");
                // Only auto-wake recent waves (within 24h) so ancient historical tasks never re-trigger.
                if let Ok(parsed_ts) = chrono::DateTime::parse_from_rfc3339(newest_child_ts) {
                    let age_secs = (chrono::Utc::now() - parsed_ts.with_timezone(&chrono::Utc)).num_seconds();
                    if age_secs > 86_400 {
                        continue;
                    }
                }
                kids.sort_by(|a, b| a.task_id.cmp(&b.task_id));
                let sig = kids
                    .iter()
                    .map(|k| format!("{}:{:?}:{}", k.task_id, k.status, k.owner_epoch))
                    .collect::<Vec<_>>()
                    .join("|");
                if st.patrol_woken_parents.get(&pid).map(String::as_str) == Some(sig.as_str()) {
                    continue;
                }
                out.push((parent.clone(), kids, sig));
            }
            out
        };

        if !active_requeue_parents.is_empty() {
            let mut st = self.write_state();
            for pid in active_requeue_parents {
                st.pending_requeue.insert(pid);
            }
        }

        for (parent, kids, sig) in parent_candidates {
            {
                let mut st = self.write_state();
                st.patrol_woken_parents.insert(parent.task_id.clone(), sig.clone());
            }
            let ok_cnt = kids
                .iter()
                .filter(|k| matches!(k.status, TaskStatus::Succeeded | TaskStatus::ReadyForReview))
                .count();
            let fail_cnt = kids.len() - ok_cnt;
            let child_lines: Vec<String> = kids
                .iter()
                .map(|k| {
                    let sum: String = k
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(260)
                        .collect();
                    format!("- {} ({:?}): {} — {}", k.task_id, k.status, k.title, sum)
                })
                .collect();
            let continuation_directive = format!(
                "[子任务回执回收 · 自动唤醒继续推进]\n父任务「{}」（{}）派发的全部 {} 个子任务已全部结束（成功 {} / 异常 {}）：\n{}\n\n请立即：\n1. 按需调用 checkpoint.read 核对关键子任务细节；\n2. 调用 plan.update 勾选已完成步骤并更新后续计划；\n3. 若仍有未完成缺口或下一波并发任务请继续派发，若目标已全部收口则调用 turn.end 输出最终交付结论。",
                parent.title,
                parent.task_id,
                kids.len(),
                ok_cnt,
                fail_cnt,
                child_lines.join("\n")
            );
            let mut wm = BTreeMap::new();
            wm.insert("signature".into(), Value::String(sig));
            wm.insert("childCount".into(), Value::from(kids.len() as u64));
            wm.insert("succeededCount".into(), Value::from(ok_cnt as u64));
            let _ = self.store.append(
                &self.store.journal_path(&parent.task_id),
                "task.patrol_wakeup",
                wm,
            );
            let mut inp = BTreeMap::new();
            inp.insert("text".into(), Value::String(continuation_directive.clone()));
            inp.insert("source".into(), Value::String("framework-monitor".into()));
            let _ = self.store.append(
                &self.store.journal_path(&parent.task_id),
                "task.input",
                inp,
            );
            let mut upd = BTreeMap::new();
            upd.insert("stage".into(), Value::String("executing".into()));
            upd.insert(
                "progressNote".into(),
                Value::String(format!("已回收 {}/{} 个子任务回执，正在唤醒继续推进", ok_cnt, kids.len())),
            );
            let _ = self.store.append(
                &self.store.journal_path(&parent.task_id),
                "task.updated",
                upd,
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&parent.task_id) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(parent.task_id.clone(), rebuilt);
            }
            let target_agent = parent
                .current_owner
                .clone()
                .or_else(|| parent.agent_key.clone())
                .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
            let _ = self.send_agent_comm("framework-monitor", &target_agent, "子任务已全部结束·自动唤醒", &continuation_directive);
            // Only emit a clean, structured human event card into the Explicit/CEO session —
            // NEVER leak internal agent directives (`checkpoint.read`, `plan.update`, `turn.end`).
            let human_items: Vec<Value> = kids
                .iter()
                .map(|k| {
                    let sum: String = k
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(220)
                        .collect();
                    let status_str = if matches!(k.status, TaskStatus::Succeeded | TaskStatus::ReadyForReview) {
                        "succeeded"
                    } else {
                        "failed"
                    };
                    json!({
                        "taskId": k.task_id,
                        "title": k.title,
                        "status": status_str,
                        "summary": sum,
                        "agentKey": k.current_owner.as_deref().or(k.agent_key.as_deref()).unwrap_or(""),
                    })
                })
                .collect();
            let card_status = if fail_cnt > 0 { "failed" } else { "succeeded" };
            let human_summary = kids
                .iter()
                .map(|k| {
                    let sum: String = k
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(220)
                        .collect();
                    format!("- {}：{}", k.title, sum)
                })
                .collect::<Vec<_>>()
                .join("\n");
            let event_card = json!({
                "kind": "subtask_receipt",
                "status": card_status,
                "sourceAgent": kids.first().and_then(|k| k.current_owner.as_deref().or(k.agent_key.as_deref())).unwrap_or("implicit"),
                "taskId": parent.task_id,
                "taskTitle": parent.title,
                "projectId": parent.project_id,
                "projectDone": false,
                "succeededCount": ok_cnt,
                "failedCount": fail_cnt,
                "items": human_items,
                "summary": human_summary,
            });
            self.append_human_event_chat(
                &target_agent,
                Some(&parent.task_id),
                event_card,
                &human_summary,
            );
            self.broadcast_update(
                "patrol.wakeup",
                json!({
                    "parentTaskId": parent.task_id,
                    "targetAgent": target_agent,
                    "childCount": kids.len(),
                    "succeededCount": ok_cnt,
                    "failedCount": fail_cnt,
                }),
            );
            // Actually enqueue a continuation turn on the parent so it never dead-waits!
            let _ = self.enqueue(&parent.task_id);
            woken_parents.push(parent.task_id);
        }

        // Phase 3: wake CEO / Explicit owner when a task enters ReadyForReview so the
        // owner ALWAYS reports progress/results to the user and either closes or calls ask.user(options).
        // Covers both top-level tasks and orphan child tasks whose parent is already closed/terminal/missing:
        // if an orphan ReadyForReview child's owner is NOT Explicit/CEO (e.g. Implicit or unregistered),
        // fall back and hand it off to the project's registered Explicit Agent so Explicit can re-dispatch
        // to Implicit or close it cleanly.
        let review_candidates: Vec<(TaskSnapshot, String, String, bool)> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| {
                    let parent_cannot_wake = match t.parent_task_id.as_deref() {
                        None => true,
                        Some(pid) => st
                            .tasks
                            .get(pid)
                            .map(|p| {
                                p.archived
                                    || p.stage == Some(TaskStage::Closed)
                                    || matches!(
                                        p.status,
                                        TaskStatus::Succeeded
                                            | TaskStatus::Failed
                                            | TaskStatus::Stopped
                                    )
                            })
                            .unwrap_or(true),
                    };
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && t.status == TaskStatus::ReadyForReview
                        && parent_cannot_wake
                        && !st.active.contains(&t.task_id)
                        && !st.queue.iter().any(|q| q == &t.task_id)
                })
                .filter_map(|t| {
                    let raw_owner = t.current_owner.as_deref().unwrap_or("");
                    let is_explicit_owner = matches!(
                        ConsoleAgentRole::from_agent_key(raw_owner),
                        ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                    );
                    let is_orphan_fallback = !is_explicit_owner;
                    if is_orphan_fallback && t.parent_task_id.is_none() && raw_owner.is_empty() {
                        return None;
                    }
                    if let Ok(parsed_ts) = chrono::DateTime::parse_from_rfc3339(&t.updated_at) {
                        if (chrono::Utc::now() - parsed_ts.with_timezone(&chrono::Utc)).num_seconds() > 86_400 {
                            return None;
                        }
                    }
                    let sig = format!("review:{}:{}", t.task_id, t.owner_epoch);
                    if st.patrol_woken_parents.get(&sig).is_some() {
                        return None;
                    }
                    Some((t.clone(), raw_owner.to_string(), sig, is_orphan_fallback))
                })
                .collect()
        };

        let mut woken_reviewers: Vec<String> = Vec::new();
        for (task, raw_owner, sig, is_orphan_fallback) in review_candidates {
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.patrol_woken_parents.insert(sig.clone(), "woken".into());
            }
            let owner = if is_orphan_fallback {
                let fallback_hub = self.resolve_registered_explicit_hub(&task);
                if let Ok(handed) = task_handoff_op(
                    &self.store,
                    &task.task_id,
                    if raw_owner.is_empty() { "framework-monitor" } else { &raw_owner },
                    &fallback_hub,
                    task.owner_epoch,
                    TaskStage::ReadyForReview,
                    Some("orphan_subagent_fallback_to_explicit"),
                    Some("父任务已关闭或不存在，自动兜底回流给显式 Agent 核查并重派或收口"),
                ) {
                    self.state
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .tasks
                        .insert(task.task_id.clone(), handed);
                }
                fallback_hub
            } else {
                raw_owner.clone()
            };
            let last_summary = task
                .checkpoint
                .as_ref()
                .map(|c| c.summary.as_str())
                .unwrap_or("子执行已交回结果");
            let review_directive = if is_orphan_fallback {
                format!(
                    "[孤儿任务兜底 · 回流显式 Agent]\n子任务「{}」（{}）的父任务已关闭或不存在，原接收方（{}）未承接，框架已自动兜底回流给你（{}）。\n最新交回摘要：{}\n\n请立即核查并处理：\n1. 若该孤儿任务仍有未完成工作，请立即重新派发给本项目隐式 Agent（ticket.create / task.create）继续执行；\n2. 若目标已全部达成或已作废，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；\n3. 若确实需要用户拍板，调用 ask.user(question=\"...\", options=[...])。",
                    task.title, task.task_id, raw_owner, owner, last_summary, task.task_id
                )
            } else {
                format!(
                    "[待验收回执 · 自动唤醒发起人汇报与收口]\n任务「{}」（{}）执行已完成并将责任交回给你（{}），当前处于待验收状态。\n最新交回摘要：{}\n\n请立即完成收口：\n1. 向用户清晰汇报已完成的结果、关键产物与状态变化；\n2. 若目标已完全达成且无需用户额外确认，直接调用 task.close(taskId=\"{}\", outcome=\"succeeded\", summary=\"...\") 正式关闭；\n3. 若需要用户验收、确认或选择下一步，必须调用 ask.user(question=\"...\", options=[\"确认验收并关闭\", \"需要补充修改\", ...]) 向用户呈现清晰可点击的选项，严禁静默停在待验收状态。",
                    task.title, task.task_id, owner, last_summary, task.task_id
                )
            };
            let mut wm = BTreeMap::new();
            wm.insert("signature".into(), Value::String(sig));
            wm.insert("owner".into(), Value::String(owner.clone()));
            let _ = self
                .store
                .append(&self.store.journal_path(&task.task_id), "task.review_wakeup", wm);
            let mut upd = BTreeMap::new();
            upd.insert("directive".into(), Value::String(review_directive.clone()));
            upd.insert("progressNote".into(), Value::String("已唤醒发起人向用户汇报并验收收口".into()));
            let _ = self
                .store
                .append(&self.store.journal_path(&task.task_id), "task.updated", upd);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(&task.task_id) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(task.task_id.clone(), rebuilt);
            }
            self.broadcast_update(
                "task.review_wakeup",
                json!({ "taskId": task.task_id, "owner": owner, "orphanFallback": is_orphan_fallback }),
            );
            let _ = self.enqueue(&task.task_id);
            woken_reviewers.push(task.task_id);
        }

        // Phase 4: detect orphan Open Tickets (no live linked task) created within 24h and
        // fall back to the project's Explicit Agent so no dispatched ticket is silently lost.
        let mut woken_orphan_tickets: Vec<String> = Vec::new();
        let open_tickets: Vec<ha_types::TicketRecord> = self
            .list_structured_tickets(None)
            .into_iter()
            .filter(|t| t.status == ha_types::TicketStatus::Open)
            .collect();
        for tkt in open_tickets {
            if let Ok(parsed_ts) = chrono::DateTime::parse_from_rfc3339(&tkt.created_at) {
                if (chrono::Utc::now() - parsed_ts.with_timezone(&chrono::Utc)).num_seconds() > 86_400 {
                    continue;
                }
            }
            let has_live_linked_task = tkt.linked_task_id.as_deref().map_or(false, |ltid| {
                let st = self.read_state();
                st.tasks.get(ltid).map_or(false, |snap| {
                    !snap.archived && snap.stage != Some(TaskStage::Closed)
                })
            });
            if has_live_linked_task {
                continue;
            }
            let sig = format!("orphan_ticket:{}", tkt.ticket_id);
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if st.patrol_woken_parents.contains_key(&sig) {
                    continue;
                }
                st.patrol_woken_parents.insert(sig, "woken".into());
            }
            let target_explicit = ha_types::default_explicit_agent_for_project(&tkt.project_id);
            let fallback_owner = if self.is_registered_agent(&target_explicit) {
                target_explicit
            } else {
                ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
            };
            let target_cwd = self.find_project_cwd(&tkt.project_id);
            let recovery_directive = format!(
                "[孤儿 Ticket 兜底唤醒 · {}]\n系统巡检发现工单「{}」（{}，指派目标：{}）仍处于 Open 状态，但没有任何在途执行任务。\n详情：{}\n\n请显式 Agent 立即核查：\n1. 若该工单仍有效且需执行，请立即调用 task.create 派发给本项目隐式 Agent（并更新工单关联）；\n2. 若该工单已被后续工单替代或作废，请调用 ticket.reject / ticket.resolve 关闭该工单并调用 task.close 收口。",
                tkt.ticket_id, tkt.title, tkt.ticket_id, tkt.assignee_agent_key, tkt.description
            );
            if let Ok(recovery_task) = self.create_task(
                TaskCreateInput {
                    title: format!("孤儿工单兜底 [{}] {}", tkt.ticket_id, tkt.title),
                    directive: recovery_directive,
                    project_id: Some(tkt.project_id.clone()),
                    parent_task_id: None,
                    ticket_id: Some(tkt.ticket_id.clone()),
                    creator_id: Some("framework-monitor".into()),
                    initial_owner: Some(fallback_owner.clone()),
                    agent_key: Some(fallback_owner),
                    workspace_cwd: target_cwd,
                    ..Default::default()
                },
                true,
            ) {
                let _ = self.update_structured_ticket(
                    &tkt.ticket_id,
                    "framework-monitor",
                    Some(ha_types::TicketStatus::InProgress),
                    Some(&recovery_task.snapshot.task_id),
                    Some("巡检发现孤儿 Open 工单（无在途任务），已自动兜底唤醒显式 Agent 核查并重派或收口"),
                );
                woken_orphan_tickets.push(tkt.ticket_id);
            }
        }

        json!({
            "ok": true,
            "anomalyIds": anomaly_ids,
            "wokenParents": woken_parents,
            "wokenReviewers": woken_reviewers,
            "wokenOrphanTickets": woken_orphan_tickets,
        })
    }

    pub(crate) fn is_registered_agent(&self, agent_key: &str) -> bool {
        let key = agent_key.trim();
        if key.is_empty() {
            return false;
        }
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut any_registered = false;
        for proj in st
            .workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
        {
            for a in &proj.agents {
                any_registered = true;
                if a.key == key {
                    return true;
                }
            }
        }
        !any_registered
    }

    /// Resolve the registered user-facing Explicit/CEO agent key for a task so that terminal
    /// summaries ALWAYS advance the visible Explicit/CEO session conversation (never falling into
    /// an unregistered orphan key).
    pub(crate) fn resolve_registered_explicit_hub(&self, snap: &TaskSnapshot) -> String {
        let registered_agents: HashSet<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .flat_map(|p| p.agents.iter().map(|a| a.key.clone()))
                .collect()
        };
        let origin = self.resolve_origin_initiator(snap);
        if matches!(
            ConsoleAgentRole::from_agent_key(&origin),
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
        ) && (registered_agents.is_empty() || registered_agents.contains(&origin))
        {
            return origin;
        }
        if let Some(pid) = snap.project_id.as_deref() {
            let proj_exp = ha_types::default_explicit_agent_for_project(pid);
            if registered_agents.contains(&proj_exp) {
                return proj_exp;
            }
        }
        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
    }

    /// Emits a formal conclusion summary into the Explicit/CEO session when a top-level task
    /// (or a task whose parent is already closed/absent) terminates, advancing the session
    /// forward as the Live Zone clears.
    pub(crate) fn emit_explicit_session_summary_if_top_level(&self, task_id: &str, summary: &str) {
        let trimmed = summary.trim();
        if trimmed.is_empty() {
            return;
        }
        let (snap_opt, has_live_parent) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let snap = st.tasks.get(task_id).cloned();
            let live_parent = snap
                .as_ref()
                .and_then(|s| s.parent_task_id.as_deref())
                .and_then(|pid| st.tasks.get(pid))
                .map(|p| {
                    !p.archived
                        && p.stage != Some(TaskStage::Closed)
                        && !matches!(
                            p.status,
                            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped
                        )
                })
                .unwrap_or(false);
            (snap, live_parent)
        };
        let Some(snap) = snap_opt else {
            return;
        };
        // Internal subagents whose parent orchestrator is still live roll up into their parent's
        // summary; top-level / explicit / CEO turns always advance the Explicit/CEO session.
        if has_live_parent && snap.subagent_role.is_some() {
            return;
        }
        let hub = self.resolve_registered_explicit_hub(&snap);
        self.append_task_conclusion_chat(trimmed, &hub, task_id);
    }

    /// Live-Turn Checkpoint + Summary Law:
    /// Every live turn exit MUST increment a checkpoint with a non-empty summary AND advance the
    /// Explicit/CEO session conversation with that summary before the Live Zone clears.
    pub(crate) fn ensure_terminal_checkpoint_and_summary(
        &self,
        task_id: &str,
        outcome: &str,
        summary_opt: Option<&str>,
        process_label: &str,
        file_changes: &[ha_types::FileChangeRecord],
    ) {
        let snap_opt = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .get(task_id)
            .cloned();
        let Some(snap) = snap_opt else {
            return;
        };
        let resolved_summary = summary_opt
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                snap.checkpoint
                    .as_ref()
                    .map(|c| c.summary.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                snap.progress_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| format!("任务「{}」已结束（{outcome}）", snap.title));

        let already_has_matching_ckpt = snap
            .checkpoint
            .as_ref()
            .map(|c| {
                c.outcome.eq_ignore_ascii_case(outcome)
                    && !c.summary.trim().is_empty()
                    && (summary_opt.is_none() || c.summary.trim() == resolved_summary)
            })
            .unwrap_or(false);

        if !already_has_matching_ckpt {
            let _ = commit_checkpoint(
                &self.store,
                task_id,
                CommitCheckpointInput {
                    outcome: outcome.to_string(),
                    summary: resolved_summary.clone(),
                    turn_count: snap.turn_count + 1,
                    compressed: Some(ha_types::CompressedCheckpoint {
                        summary: resolved_summary.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some(process_label.to_string()),
                        result: Some(resolved_summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: file_changes.to_vec(),
                    }),
                    recovery_state: None,
                },
            );
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
        }
        self.emit_explicit_session_summary_if_top_level(task_id, &resolved_summary);
    }

    /// Resolve the registered upward receiver for a completed non-explicit task so summaries
    /// NEVER fall into a black hole when `creator_id == holder` or `creator_id` is an unregistered
    /// orphan agent key. Falls back to the project's registered Explicit agent or `global:ceo`.
    fn resolve_registered_return_target(&self, snap: &TaskSnapshot, holder: &str) -> String {
        let registered_agents: HashSet<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.workspaces
                .global_projects
                .iter()
                .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
                .flat_map(|p| p.agents.iter().map(|a| a.key.clone()))
                .collect()
        };
        let is_valid_receiver = |cand: &str| -> bool {
            let c = cand.trim();
            !c.is_empty() && c != "user" && c != holder && registered_agents.contains(c)
        };

        // 1. Live parent task's agent_key
        if let Some(pid) = snap.parent_task_id.as_deref() {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some(parent) = st.tasks.get(pid) {
                if let Some(ak) = parent.agent_key.as_deref() {
                    if is_valid_receiver(ak) {
                        return ak.to_string();
                    }
                }
            }
        }
        // 2. Canonical Ticket issuer (`from_agent_key`)
        if let Some(tkt_id) = snap.ticket_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let tickets = self.list_structured_tickets(None);
            if let Some(rec) = tickets.iter().find(|t| t.ticket_id == tkt_id) {
                if is_valid_receiver(&rec.from_agent_key) {
                    return rec.from_agent_key.clone();
                }
            }
        }
        // 3. Explicit creator_id if registered (or well-formed Explicit/CEO role) and distinct from holder
        if let Some(creator) = snap.creator_id.as_deref() {
            let c = creator.trim();
            let is_explicit_or_ceo = matches!(
                ConsoleAgentRole::from_agent_key(c),
                ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo
            );
            if is_valid_receiver(c) || (!c.is_empty() && c != "user" && c != holder && is_explicit_or_ceo) {
                return c.to_string();
            }
        }
        // 4. Root origin initiator (if registered and distinct from holder)
        let origin = self.resolve_origin_initiator(snap);
        if is_valid_receiver(&origin) {
            return origin;
        }
        // 5. Same project's registered Explicit agent
        if let Some(proj_id) = snap.project_id.as_deref() {
            let exp = ha_types::default_explicit_agent_for_project(proj_id);
            if is_valid_receiver(&exp) {
                return exp;
            }
        }
        // 6. Guaranteed top-level fallback: Global CEO (`global:ceo`)
        ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
    }

    /// Walks `parent_task_id` chain up to find the root task ID for full concurrent dispatch correlation.
    pub fn resolve_root_task_id(&self, task_id: &str) -> String {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut cur = task_id.to_string();
        for _ in 0..16 {
            let Some(parent) = st
                .tasks
                .get(&cur)
                .and_then(|t| t.parent_task_id.as_deref())
                .filter(|p| !p.trim().is_empty() && *p != cur.as_str())
            else {
                break;
            };
            cur = parent.to_string();
        }
        cur
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_dispatch_event(
        &self,
        task_id: &str,
        parent_task_id: Option<&str>,
        ticket_id: Option<&str>,
        actor_agent_key: &str,
        target_agent_key: Option<&str>,
        subagent_role: Option<ha_types::SubagentRole>,
        task_kind: Option<ha_types::TaskKind>,
        action: &str,
        status: &str,
        review_receipt_id: Option<&str>,
        summary: Option<&str>,
    ) {
        let root_task_id = self.resolve_root_task_id(task_id);
        let role_str = subagent_role.map(|r| match r {
            ha_types::SubagentRole::Planner => "planner".to_string(),
            ha_types::SubagentRole::Worker => "worker".to_string(),
            ha_types::SubagentRole::Reviewer => "reviewer".to_string(),
        });
        let kind_str = task_kind.map(|k| match k {
            ha_types::TaskKind::Simple => "simple".to_string(),
            ha_types::TaskKind::Fast => "fast".to_string(),
            ha_types::TaskKind::Search => "search".to_string(),
            ha_types::TaskKind::Coding => "coding".to_string(),
            ha_types::TaskKind::Debug => "debug".to_string(),
        });
        let ev = ha_operators::dispatch_log_op::DispatchLogEvent {
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            root_task_id,
            task_id: task_id.to_string(),
            parent_task_id: parent_task_id.map(ToString::to_string),
            ticket_id: ticket_id.map(ToString::to_string),
            actor_agent_key: actor_agent_key.to_string(),
            target_agent_key: target_agent_key.map(ToString::to_string),
            subagent_role: role_str,
            task_kind: kind_str,
            action: action.to_string(),
            status: status.to_string(),
            review_receipt_id: review_receipt_id.map(ToString::to_string),
            summary: summary.map(|s| s.chars().take(240).collect()),
        };
        ha_operators::dispatch_log_op::append_dispatch_event(&self.config.data_root, &ev);
    }

    /// Mints an unforgeable runtime `ReviewReceipt` on the parent task's journal when an
    /// independent `reviewer` subagent finishes.
    pub fn mint_review_receipt_for_parent(
        &self,
        reviewer_snap: &TaskSnapshot,
        reviewer_holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
    ) -> Option<ha_types::ReviewReceipt> {
        let parent_tid = reviewer_snap.parent_task_id.as_deref()?;
        let receipt = ha_operators::review_op::build_review_receipt(
            reviewer_snap,
            reviewer_holder,
            outcome,
            explicit_verdict,
            summary_note,
        );
        if let Ok(Value::Object(map)) = serde_json::to_value(&receipt) {
            let mut bm = BTreeMap::new();
            for (k, v) in map {
                bm.insert(k, v);
            }
            let _ = self
                .store
                .append(&self.store.journal_path(parent_tid), "review.receipt", bm);
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(parent_tid) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(parent_tid.to_string(), rebuilt);
            }
        }
        self.record_dispatch_event(
            parent_tid,
            None,
            reviewer_snap.ticket_id.as_deref(),
            reviewer_holder,
            None,
            Some(ha_types::SubagentRole::Reviewer),
            reviewer_snap.task_kind,
            "review.receipt",
            &receipt.verdict,
            Some(&receipt.receipt_id),
            Some(summary_note),
        );
        Some(receipt)
    }

    /// Returns `true` when task `tid` requires a Planner contract & independent Reviewer
    /// runtime receipt (`Coding` or `Debug` tasks, OR any task that declared non-empty
    /// `writeScope` or recorded actual `file_changes`). Pure `Search`/`Simple` tasks return `false`.
    pub fn task_requires_plan_and_review(&self, tid: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let Some(task) = st.tasks.get(tid) else {
            return false;
        };
        if let Some(kind) = task.task_kind {
            if kind.skips_plan_and_review_gate() {
                return false;
            }
            if kind.requires_plan_and_review() {
                return true;
            }
        }
        if !task.write_scope.is_empty() {
            return true;
        }
        let has_file_changes = |t: &TaskSnapshot| -> bool {
            t.checkpoints.iter().any(|c| {
                c.compressed
                    .as_ref()
                    .map(|cm| !cm.file_changes.is_empty())
                    .unwrap_or(false)
            })
        };
        if has_file_changes(task) {
            return true;
        }
        for child in st.tasks.values() {
            if child.archived || child.parent_task_id.as_deref() != Some(tid) {
                continue;
            }
            if child.task_kind.map(|k| k.requires_plan_and_review()).unwrap_or(false)
                || (child.subagent_role == Some(ha_types::SubagentRole::Worker)
                    && !child.write_scope.is_empty())
                || has_file_changes(child)
            {
                return true;
            }
        }
        false
    }

    /// Enforces the runtime-minted `ReviewReceipt` gate before returning/closing a coding/debug task.
    /// Returns `Ok(Some(receipt))` when a valid `verdict == "ok"` receipt exists, `Ok(None)` when
    /// the task is non-coding/search or when an independent reviewer exhausted all providers (3-tier fallback),
    /// or `Err(reason)` when blocked.
    pub fn check_review_receipt_gate(&self, tid: &str) -> Result<Option<ha_types::ReviewReceipt>, String> {
        if !self.task_requires_plan_and_review(tid) {
            return Ok(None);
        }
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let Some(task) = st.tasks.get(tid) else {
            return Ok(None);
        };
        // Only enforce on root Implicit orchestrator tasks (not on leaf planner/worker/reviewer
        // subagents, nor on nested child tasks whose parent is already an `:implicit` orchestrator
        // owning the unified ReviewReceipt gate for the subtree).
        if task.subagent_role.is_some() {
            return Ok(None);
        }
        if let Some(pid) = task.parent_task_id.as_deref() {
            if let Some(parent) = st.tasks.get(pid) {
                let parent_is_implicit = parent
                    .agent_key
                    .as_deref()
                    .map(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                    .unwrap_or(false);
                if parent_is_implicit {
                    return Ok(None);
                }
            }
        }
        // Require the LATEST ReviewReceipt to be `"ok"` (a newer `"rejected"` receipt invalidates stale `"ok"`).
        if let Some(ok_rec) = task.review_receipts.last().filter(|r| r.verdict == "ok") {
            return Ok(Some(ok_rec.clone()));
        }
        // For Explicit/CEO closing a parent task: verify ALL direct coding/debug child Implicit tasks
        // have their LATEST ReviewReceipt == `"ok"` (never pass if any sibling is unreviewed or rejected).
        let coding_children: Vec<&TaskSnapshot> = st
            .tasks
            .values()
            .filter(|c| {
                !c.archived
                    && c.parent_task_id.as_deref() == Some(tid)
                    && c.subagent_role.is_none()
                    && c.task_kind.map(|k| k.requires_plan_and_review()).unwrap_or(false)
            })
            .collect();
        if !coding_children.is_empty()
            && coding_children
                .iter()
                .all(|c| c.review_receipts.last().map(|r| r.verdict == "ok").unwrap_or(false))
        {
            if let Some(ok_rec) = coding_children
                .iter()
                .rev()
                .find_map(|c| c.review_receipts.last().cloned())
            {
                return Ok(Some(ok_rec));
            }
        }
        // Allow 3-tier provider-failure fallback ONLY if a reviewer subagent actually ran and failed due to provider exhaustion.
        let reviewer_provider_exhausted = st.tasks.values().any(|c| {
            !c.archived
                && c.parent_task_id.as_deref() == Some(tid)
                && c.subagent_role == Some(ha_types::SubagentRole::Reviewer)
                && c.status == TaskStatus::Failed
                && c.error.is_some()
        });
        if reviewer_provider_exhausted {
            return Ok(None);
        }
        Err(
            "独立 Review 运行时回执门禁拒绝：当前任务属于 coding / debug（或存在文件写入），但尚未拿到独立 reviewer 完成后由 runtime 签发的通过回执（ReviewReceipt verdict=ok）。请先调用 task.create(subagentRole=\"reviewer\", writeScope=[], ...) 完成独立审查（含根因分析或代码改动复核）并拿到 runtime ReviewReceipt 后，再返回或关闭 Ticket。"
                .to_string(),
        )
    }

    pub fn return_ownership_to_creator(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        outcome: &str,
        explicit_verdict: Option<&str>,
        summary_note: &str,
    ) -> Option<String> {
        // Memory Approval independent Reviewer callback: record advice, auto-reject only on
        // REJECT when auto mode is enabled (APPROVE always requires human confirmation), and self-close.
        if self.complete_memory_independent_review(snap, outcome, summary_note) {
            return None;
        }
        let holder_role = ConsoleAgentRole::from_agent_key(holder);
        let is_non_explicit = matches!(
            holder_role,
            ConsoleAgentRole::Implicit | ConsoleAgentRole::Memory
        );
        let target = if is_non_explicit {
            self.resolve_registered_return_target(snap, holder)
        } else {
            let creator = snap.creator_id.as_deref()?;
            if creator.trim().is_empty() || creator == holder || creator == "user" {
                return None;
            }
            creator.to_string()
        };
        // Runtime-Minted ReviewReceipt Law: ONLY when an independent `reviewer` subagent
        // completes its turn does the runtime mint an unforgeable `review.receipt` event on
        // the parent task's journal — even when both reviewer and parent share `proj:implicit`.
        if snap.subagent_role == Some(ha_types::SubagentRole::Reviewer) {
            let _ = self.mint_review_receipt_for_parent(
                snap,
                holder,
                outcome,
                explicit_verdict,
                summary_note,
            );
        }
        let is_same_agent_subagent = target == holder
            && (snap
                .parent_task_id
                .as_deref()
                .map(|p| !p.trim().is_empty())
                .unwrap_or(false)
                || snap.subagent_role.is_some());
        if target.trim().is_empty() || (target == holder && !is_same_agent_subagent) {
            return None;
        }
        // Independent Reviewer rejection MUST bounce directly back to the parent orchestrator
        // (`ReadyForReview`), NEVER entering `BlockedEscalated` / Human Approval Inbox.
        let is_reviewer_subagent = snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
        let target_stage = match outcome {
            "failed" if !is_reviewer_subagent => TaskStage::BlockedEscalated,
            _ => TaskStage::ReadyForReview,
        };
        let reason = match outcome {
            "failed" if is_reviewer_subagent => "reviewer_rejected_return_to_parent",
            "failed" => "execution_failed_return_to_creator",
            "stopped" => "execution_stopped_return_to_creator",
            _ => "execution_completed_return_to_creator",
        };
        let cur_epoch = self
            .store
            .rebuild_task_snapshot(task_id)
            .map(|s| s.owner_epoch)
            .unwrap_or(snap.owner_epoch);
        let handed_ok = if let Ok(handed) = task_handoff_op(
            &self.store,
            task_id,
            holder,
            &target,
            cur_epoch,
            target_stage,
            Some(reason),
            Some(summary_note),
        ) {
            self.state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .insert(task_id.to_string(), handed);
            true
        } else {
            false
        };

        self.record_dispatch_event(
            task_id,
            snap.parent_task_id.as_deref(),
            snap.ticket_id.as_deref(),
            holder,
            Some(&target),
            snap.subagent_role,
            snap.task_kind,
            "ownership.return",
            outcome,
            None,
            Some(summary_note),
        );

        // Guaranteed Final Summary Presentation Law:
        // When a non-explicit runtime (`:implicit`) finishes and there is NO open parent task
        // left to wake up and synthesize, deliver a clear final summary directly to the receiving
        // user-facing Explicit/CEO agent's chat so the user NEVER faces a silent idle screen.
        let clean_summary = summary_note.trim();
        if is_non_explicit && !clean_summary.is_empty() && holder_role != ConsoleAgentRole::Memory {
            let has_open_parent_to_wake = snap
                .parent_task_id
                .as_deref()
                .and_then(|pid| self.get_task(pid))
                .map(|p| {
                    !p.snapshot.archived
                        && p.snapshot.stage != Some(TaskStage::Closed)
                        && !p.snapshot.status.is_terminal()
                })
                .unwrap_or(false);
            let target_role = ConsoleAgentRole::from_agent_key(&target);
            if !has_open_parent_to_wake
                && matches!(target_role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit)
            {
                let card_status = match outcome {
                    "failed" => "failed",
                    "stopped" => "stopped",
                    _ => "succeeded",
                };
                let project_has_other_live = snap.project_id.as_deref().map(|pid| {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.tasks.values().any(|t| {
                        t.task_id != task_id
                            && !t.archived
                            && t.project_id.as_deref() == Some(pid)
                            && t.stage != Some(TaskStage::Closed)
                            && !t.status.is_terminal()
                    })
                }).unwrap_or(false);
                let event_card = json!({
                    "kind": "task_delivery",
                    "status": card_status,
                    "sourceAgent": holder,
                    "taskId": task_id,
                    "taskTitle": snap.title,
                    "ticketId": snap.ticket_id,
                    "projectId": snap.project_id,
                    "projectDone": !project_has_other_live,
                    "summary": clean_summary,
                });
                self.append_human_event_chat(
                    &target,
                    Some(task_id),
                    event_card,
                    clean_summary,
                );
            }
        }

        if handed_ok {
            Some(target)
        } else {
            None
        }
    }

    pub(crate) fn live_child_ids(&self, parent_task_id: &str) -> Vec<String> {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut ids: Vec<String> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.parent_task_id.as_deref() == Some(parent_task_id)
                    && !matches!(t.stage, Some(TaskStage::Closed | TaskStage::ReadyForReview))
                    && (st.active.contains(&t.task_id)
                        || st.queue.iter().any(|q| q == &t.task_id)
                        || matches!(
                            t.status,
                            TaskStatus::Created
                                | TaskStatus::Queued
                                | TaskStatus::Running
                                | TaskStatus::Waiting
                                | TaskStatus::Blocked
                        ))
            })
            .map(|t| t.task_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn has_live_children(&self, parent_task_id: &str) -> bool {
        !self.live_child_ids(parent_task_id).is_empty()
    }

    pub(crate) fn live_outgoing_ticket_ids(&self, from_task_id: &str) -> Vec<String> {
        // Read tickets.jsonl BEFORE acquiring self.state.read() so we never hold RwLock across disk I/O.
        let tickets = self.list_structured_tickets(None);
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let mut ids: Vec<String> = tickets
            .into_iter()
            .filter(|t| {
                if t.from_task_id.as_deref() != Some(from_task_id)
                    || !matches!(
                        t.status,
                        ha_types::TicketStatus::Open | ha_types::TicketStatus::InProgress
                    )
                {
                    return false;
                }
                if let Some(ref ltid) = t.linked_task_id {
                    if let Some(child) = st.tasks.get(ltid) {
                        let still_live = !child.archived
                            && !matches!(child.stage, Some(TaskStage::Closed | TaskStage::ReadyForReview))
                            && (st.active.contains(ltid)
                                || st.queue.iter().any(|q| q == ltid)
                                || matches!(
                                    child.status,
                                    TaskStatus::Created
                                        | TaskStatus::Queued
                                        | TaskStatus::Running
                                        | TaskStatus::Waiting
                                        | TaskStatus::Blocked
                                ));
                        if !still_live {
                            return false;
                        }
                    }
                }
                true
            })
            .map(|t| t.ticket_id)
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn has_inflight_delegations(&self, task_id: &str) -> bool {
        self.has_live_children(task_id)
            || !self.live_outgoing_ticket_ids(task_id).is_empty()
            || self.has_pending_timer(task_id)
    }

    pub(crate) fn cascade_close_reviewed_children(&self, parent_task_id: &str, outcome: &str) {
        let child_ids: Vec<String> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.parent_task_id.as_deref() == Some(parent_task_id)
                        && t.stage != Some(TaskStage::Closed)
                        && t.status == TaskStatus::ReadyForReview
                })
                .map(|t| t.task_id.clone())
                .collect()
        };
        for cid in child_ids {
            if let Ok(closed) = ha_operators::task_ops::task_close_op(
                &self.store,
                &cid,
                "admin",
                &[],
                outcome,
                Some("父任务已正式关闭，级联收口待验收子任务"),
            ) {
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(cid.clone(), closed);
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": cid, "closed": true, "cascadeFromParent": parent_task_id }),
                );
            }
        }
    }

    /// Non-blocking Manager Advisory for unproductive zero-progress handoff loops.
    /// Normal multi-round collaboration across Explicit <-> Implicit or across projects is NEVER
    /// brutally circuit-broken. Only if >= 6 consecutive handoffs occur between the same pair
    /// with ZERO real progress (`checkpoint`, successful `tool.result`, or `task.input`), return
    /// an advisory prompting the Explicit/CEO Manager to inspect details and stop/close or redirect.
    pub(crate) fn detect_unproductive_handoff_advisory(
        &self,
        task_id: &str,
        from_owner: &str,
        to_owner: &str,
    ) -> Option<String> {
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let last_progress_seq = entries
            .iter()
            .rev()
            .find(|e| {
                matches!(
                    e.kind.as_str(),
                    "task.input" | "task.approval_resolved" | "checkpoint"
                ) || (e.kind == "tool.result"
                    && e.data.get("ok").and_then(|v| v.as_bool()) == Some(true)
                    && e.data.get("name").and_then(|v| v.as_str()) != Some("task.handoff"))
            })
            .map(|e| e.seq)
            .unwrap_or(0);
        let mut pair_bounces = 0usize;
        let norm_pair = |a: &str, b: &str| -> (String, String) {
            if a <= b {
                (a.to_string(), b.to_string())
            } else {
                (b.to_string(), a.to_string())
            }
        };
        let target_pair = norm_pair(from_owner, to_owner);
        for e in entries.iter().filter(|e| e.seq > last_progress_seq) {
            if e.kind == "task.handoff" {
                let a = e
                    .data
                    .get("fromOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let b = e
                    .data
                    .get("toOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !a.is_empty() && !b.is_empty() && norm_pair(a, b) == target_pair {
                    pair_bounces += 1;
                }
            }
        }
        if pair_bounces >= 6 {
            Some(format!(
                "Manager 提示：该任务在无新进展（无新 checkpoint/有效工具结果）的情况下已在 {} ↔ {} 之间连续往返 {} 次。请由显式 Manager 自行调用 task.inspect / checkpoint.read 核查细节，并决定调整方案或直接调用 task.close 停止关闭。",
                from_owner, to_owner, pair_bounces
            ))
        } else {
            None
        }
    }

    pub(crate) fn project_exists(&self, project_id: &str) -> bool {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        st.workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
            .any(|p| p.id == project_id)
    }

    pub(crate) fn notify_dag_reevaluation(&self, trigger_task_id: &str, trigger_kind: &str) {
        let (summary, parent_owner, task_title, task_status) = {
            let st = self.read_state();
            let snap = st.tasks.get(trigger_task_id);
            let proj_id = snap.and_then(|s| s.project_id.clone());
            let scoped: HashMap<String, TaskSnapshot> = st
                .tasks
                .iter()
                .filter(|(_, t)| proj_id.is_none() || t.project_id == proj_id)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let summary = ha_operators::dag_sched_op::summarize_dag_state(&scoped, &st.active);
            let parent_owner = snap
                .and_then(|s| s.parent_task_id.as_deref())
                .and_then(|pid| st.tasks.get(pid))
                .and_then(|p| p.current_owner.clone().or_else(|| p.creator_id.clone()));
            let implicit_target = parent_owner
                .filter(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                .or_else(|| {
                    snap.and_then(|s| s.agent_key.clone())
                        .filter(|k| ConsoleAgentRole::from_agent_key(k) == ConsoleAgentRole::Implicit)
                })
                .or_else(|| proj_id.as_deref().map(ha_types::default_implicit_agent_for_project));
            (
                summary,
                implicit_target,
                snap.map(|s| s.title.clone()).unwrap_or_default(),
                snap.map(|s| s.status),
            )
        };
        self.broadcast_update(
            "dag.reevaluated",
            json!({
                "triggerTaskId": trigger_task_id,
                "triggerKind": trigger_kind,
                "dagSummary": summary,
            }),
        );
        if let Some(parent_key) = parent_owner {
            if !summary.blocked_by_failure.is_empty()
                || matches!(task_status, Some(TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Blocked))
            {
                let body = format!(
                    "任务 {}（{}）触发 DAG 重评（{}）：就绪 {} 个、运行中 {} 个、受上游失败阻塞 {} 个。",
                    task_title,
                    trigger_task_id,
                    trigger_kind,
                    summary.ready_ids.len(),
                    summary.active_ids.len(),
                    summary.blocked_by_failure.len()
                );
                let _ = self.send_agent_comm("dag-scheduler", &parent_key, "DAG 重评通知", &body);
            }
        }
    }

    pub fn runtime_status(&self) -> Value {
        let tasks = self.list_tasks(None);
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
            "saveSuccessLogs": self.save_success_logs_enabled(),
            "busyInputMode": self.busy_input_mode(),
            "defaultProvider": default_id,
            "defaultModel": def.model,
            "providers": providers,
            "startupGate": self.get_startup_inference_gate(),
            "tasks": tasks,
        })
    }

    /// Public HTTP bridge for managed execution backends (such as AGY CLI in `"native"` mode)
    /// to invoke HumanAgent's built-in orchestration and context tools (`task.create`,
    /// `ticket.create`, `scope.status`, `checkpoint.read`, `board.read`, `ask.agent`, etc.).
    pub async fn invoke_kernel_tool_http(
        self: &Arc<Self>,
        task_id: &str,
        tool_name: &str,
        arguments: BTreeMap<String, Value>,
    ) -> Result<ha_types::ToolResult, KernelError> {
        let snap = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        let holder = snap
            .current_owner
            .clone()
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| ha_types::DEFAULT_CEO_AGENT_KEY.to_string());
        let call = ha_types::ToolCall {
            call_id: format!("http-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            name: tool_name.trim().to_string(),
            arguments,
        };
        match self.handle_kernel_tool(task_id, &snap, &holder, &call, &[]).await {
            Some(res) => Ok(res),
            None => Err(KernelError::Invalid(format!(
                "不支持通过 kernel-tool 桥接调用工具：{tool_name}"
            ))),
        }
    }

    pub fn get_provider_pool_config(&self) -> Value {
        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
        let pool: Vec<Value> = st
            .provider_pool
            .values()
            .map(|e| {
                let oauth_status = if e.kind == "codex-oauth" {
                    Some(self.codex_oauth_status(&e.id))
                } else {
                    None
                };
                json!({
                    "id": e.id,
                    "kind": e.kind,
                    "label": e.label,
                    "enabled": e.enabled,
                    "protocol": e.protocol,
                    "baseUrl": e.base_url,
                    "hasApiKey": e.api_key.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false),
                    "model": e.model,
                    "models": e.models,
                    "headers": e.headers,
                    "effort": e.effort,
                    "promptMode": e.prompt_mode,
                    "timeoutMs": e.timeout_ms,
                    "oauthStatus": oauth_status,
                })
            })
            .collect();
        let default_provider = st
            .default_provider_id
            .as_deref()
            .map(ha_config::canonical_provider_id)
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if self.config.default_endpoint.protocol == ha_types::ProviderProtocol::Anthropic {
                    "rcc-anthropic".to_string()
                } else {
                    "rcc-responses".to_string()
                }
            });
        let default_model = st
            .default_model_id
            .clone()
            .unwrap_or_else(|| self.config.default_endpoint.model.clone());
        json!({
            "ok": true,
            "configPath": self.config.data_root.join("config.toml").display().to_string(),
            "defaultProvider": default_provider,
            "defaultModel": default_model,
            "hasLocalCodexAuth": codex_oauth::has_local_codex_auth_file(),
            "pool": pool,
            "subagentDefaults": st.subagent_defaults,
        })
    }

    pub fn upsert_provider_pool_entry(
        &self,
        entry: ha_config::ProviderPoolEntry,
    ) -> Result<Value, KernelError> {
        let saved = ha_config::upsert_provider_in_config_toml(&self.config.data_root, &entry)
            .map_err(KernelError::Invalid)?;
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.provider_pool.insert(saved.id.clone(), saved);
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    pub fn delete_provider_pool_entry(&self, provider_id: &str) -> Result<Value, KernelError> {
        let _ = ha_config::delete_provider_from_config_toml(&self.config.data_root, provider_id)
            .map_err(KernelError::Invalid)?;
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.provider_pool.remove(provider_id.trim());
            if st.default_provider_id.as_deref() == Some(provider_id.trim()) {
                st.default_provider_id = None;
            }
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    pub fn update_provider_defaults(
        &self,
        default_provider: Option<String>,
        default_model: Option<String>,
        subagent_defaults: BTreeMap<String, ha_config::SubagentDefaultConfig>,
    ) -> Result<Value, KernelError> {
        ha_config::update_provider_defaults_in_config_toml(
            &self.config.data_root,
            default_provider.as_deref(),
            default_model.as_deref(),
            &subagent_defaults,
        )
        .map_err(KernelError::Invalid)?;
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(dp) = default_provider {
                let t = dp.trim();
                st.default_provider_id = if t.is_empty() { None } else { Some(t.to_string()) };
            }
            if let Some(dm) = default_model {
                let t = dm.trim();
                st.default_model_id = if t.is_empty() { None } else { Some(t.to_string()) };
            }
            for (role, cfg) in subagent_defaults {
                if cfg.provider.as_deref().map(str::trim).unwrap_or("").is_empty()
                    && cfg.model.as_deref().map(str::trim).unwrap_or("").is_empty()
                    && cfg.fallback_provider.as_deref().map(str::trim).unwrap_or("").is_empty()
                    && cfg.fallback_model.as_deref().map(str::trim).unwrap_or("").is_empty()
                {
                    st.subagent_defaults.remove(&role);
                } else {
                    st.subagent_defaults.insert(role, cfg);
                }
            }
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    fn record_and_count_recent_startups(&self) -> usize {
        let path = self.config.data_root.join("startup-history.json");
        let now = chrono::Utc::now().timestamp();
        let mut timestamps: Vec<i64> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<i64>>(&raw).ok())
            .unwrap_or_default();
        timestamps.retain(|ts| now - *ts <= STARTUP_STORM_WINDOW_SECS);
        timestamps.push(now);
        if let Ok(json_str) = serde_json::to_string(&timestamps) {
            let _ = write_file_atomic(&path, &json_str);
        }
        timestamps.len()
    }

    pub fn get_startup_inference_gate(&self) -> StartupInferenceGateState {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .startup_inference_gate
            .clone()
    }

    /// Resolve the single global startup restart-storm inference gate (works for both headless API & UI modal).
    pub fn resolve_startup_inference_gate(
        self: &Arc<Self>,
        allow_inference: bool,
    ) -> StartupInferenceGateState {
        let pending_ids = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let ids = std::mem::take(&mut st.startup_inference_gate.pending_task_ids);
            st.startup_inference_gate.paused = false;
            st.startup_inference_gate.reason = None;
            st.startup_inference_gate.triggered_at = None;
            ids
        };
        // Reset startup history window to current moment after explicit user decision
        let path = self.config.data_root.join("startup-history.json");
        if let Ok(json_str) = serde_json::to_string(&vec![chrono::Utc::now().timestamp()]) {
            let _ = write_file_atomic(&path, &json_str);
        }
        if allow_inference {
            for tid in pending_ids {
                let _ = self.enqueue(&tid);
            }
            self.drain_queue();
        }
        let updated = self.get_startup_inference_gate();
        self.broadcast_update("runtime.startup_gate_updated", json!(updated));
        updated
    }

    pub fn scope_status(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let tasks = self.list_tasks(project_id);
        let proj_cfg = self.get_project_concurrency(project_id);
        let (global_busy, active_snapshot, proj_meta, workspaces_snapshot) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let meta = project_id.and_then(|pid| {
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
        let global_free = self.config.max_concurrent_tasks.saturating_sub(global_busy);
        let project_free = proj_cfg.max_concurrency.saturating_sub(project_busy);
        let available_slots = global_free.min(project_free);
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
                    "writeScope": s.write_scope,
                    "createdAt": s.created_at,
                    "updatedAt": s.updated_at,
                    "summary": brief,
                })
            })
            .collect();
        let caller_proj_id = ha_types::project_id_from_agent_key(caller_agent_key);
        let workspaces_summary: Vec<Value> = workspaces_snapshot
            .iter()
            .map(|w| {
                let projs: Vec<Value> = w
                    .projects
                    .iter()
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
                json!({
                    "workspaceId": w.id,
                    "name": w.name,
                    "cwd": w.cwd,
                    "projects": projs,
                })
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
                "running": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Running).count(),
                "queued": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Queued).count(),
                "succeeded": succeeded_count,
                "blocked": blocked_count,
                "stopped": tasks.iter().filter(|t| t.snapshot.status == TaskStatus::Stopped).count(),
                "failed": failed_count,
            },
            "tasks": compact_tasks,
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

    /// Single authoritative non-UI state projection entry/exit:
    /// converges `scope_status`, structured `tickets.jsonl`, `tasks`, board lanes, and pending approvals
    /// so `board.read`, `GET /api/agents/{key}/state`, and internal callers never drift.
    pub fn unified_state_snapshot(&self, caller_agent_key: &str, project_id: Option<&str>) -> Value {
        let scope = self.scope_status(caller_agent_key, project_id);
        let tasks = self.list_tasks(project_id);
        let tickets = self.list_structured_tickets(project_id);
        let approvals = self.list_pending_approvals_for_agent(Some(caller_agent_key));
        let mut lanes = serde_json::Map::new();
        let lane = |pred: fn(TaskStatus) -> bool| -> Vec<Value> {
            tasks
                .iter()
                .filter(|t| pred(t.snapshot.status))
                .map(|t| {
                    json!({
                        "taskId": t.snapshot.task_id,
                        "ticketId": t.snapshot.ticket_id,
                        "title": t.snapshot.title,
                        "status": t.snapshot.status,
                        "semanticStage": t.semantic_stage,
                        "agentKey": t.snapshot.agent_key,
                        "currentOwner": t.snapshot.current_owner,
                        "updatedAt": t.snapshot.updated_at,
                    })
                })
                .collect()
        };
        lanes.insert("running".into(), json!(lane(|s| matches!(s, TaskStatus::Running | TaskStatus::Queued))));
        lanes.insert("waiting".into(), json!(lane(|s| matches!(s, TaskStatus::Waiting | TaskStatus::Blocked))));
        lanes.insert("readyForReview".into(), json!(lane(|s| s == TaskStatus::ReadyForReview)));
        lanes.insert("completedRecent".into(), json!(lane(|s| matches!(s, TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped)).into_iter().take(12).collect::<Vec<_>>()));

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
        let ceo_own = rt.list_tasks_for_agent(Some("global:ceo"));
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
                    creator_id: Some("global:ceo".into()),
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
        assert_eq!(ap.origin_initiator, "global:ceo");
        assert_eq!(ap.current_approver, "global:ceo");
        // Explicit-First Law: Implicit escalation routes to CEO/Explicit first (`requires_human == false`),
        // never bypassing Explicit/CEO straight into the human Approval Inbox.
        assert!(!ap.requires_human);
        assert!(rt
            .list_pending_approvals_for_agent(Some("global:ceo"))
            .iter()
            .any(|t| t.snapshot.task_id == ceo_root.snapshot.task_id));
        let inbox_before = rt.list_approval_inbox();
        assert_eq!(inbox_before["totalItems"].as_u64().unwrap_or(99), 0);

        // Only after Explicit/CEO explicitly calls `approval.escalate` does it require human approval.
        let escalated = rt
            .resolve_task_approval(
                &ceo_root.snapshot.task_id,
                "escalate",
                "global:ceo",
                Some("涉及危险系统目录，需人类最终确认"),
            )
            .await
            .unwrap();
        assert!(escalated.snapshot.pending_approval.as_ref().unwrap().requires_human);
        let inbox_after = rt.list_approval_inbox();
        assert_eq!(inbox_after["totalItems"].as_u64().unwrap_or(0), 1);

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
        assert_eq!(steps[0].id, "s2");
        assert_eq!(steps[0].status, ha_types::PlanStepStatus::Removed);
        assert_eq!(steps[2].title, "Edited step title");
        assert_eq!(steps[2].previous_title.as_deref(), Some("Original step title"));

        // Two-layer memory lifecycle: scan records Layer 1 stream memory only (no auto-pending noise);
        // curated proposals enter [未审批] -> approve writes file as [已审批] -> remove deletes from memory & file -> unrelated request evicts memorized checkpoint
        assert!(
            rt.scan_completed_task_for_memory(&approve_task.snapshot.task_id)
                .is_none(),
            "routine task scan must record stream memory without auto-enqueuing pending approval"
        );
        assert!(rt.is_task_memorized("p2", &approve_task.snapshot.task_id));
        let mem = rt.propose_memory_for_approval(
            ha_types::MemoryTargetScope::ProjectMemory,
            Some("p2"),
            Some(&approve_task.snapshot.task_id),
            "need-approval ontology rule",
            "审批通过后必须写入长期架构规则（need-approval）",
        );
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
        assert!(
            rt.run_daily_midnight_consolidation().is_none(),
            "midnight consolidation must NOT auto-dump raw task event logs"
        );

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
    async fn p0_cross_workspace_boundary_and_ready_for_review_wave_wakeup() {
        let dir = std::env::temp_dir().join(format!("ha-p0-audit-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let mk_args = |val: Value| -> BTreeMap<String, Value> {
            val.as_object()
                .cloned()
                .map(|m| m.into_iter().collect())
                .unwrap_or_default()
        };

        let ws_b = rt.create_workspace("ws-b", dir.to_str().unwrap());
        let proj_b = ws_b.projects[0].id.clone();
        let proj_b_explicit = format!("{proj_b}:explicit");
        let proj_b_implicit = format!("{proj_b}:implicit");

        // 1. scope.status for CEO must expose explicitAgentKey of external project but NOT implicitAgentKey
        let scope = rt.scope_status("global:ceo", None);
        let ws_list = scope["workspaces"].as_array().unwrap();
        let b_proj_json = &ws_list[0]["projects"][0];
        assert_eq!(b_proj_json["explicitAgentKey"].as_str(), Some(proj_b_explicit.as_str()));
        assert!(b_proj_json.get("implicitAgentKey").is_none());

        // 2. Cross-project task.create / ticket.create / comm.send targeting external :implicit must be rejected
        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "CEO parent".into(),
                    directive: "orchestrate".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("global:ceo".into()),
                    initial_owner: Some("global:implicit".into()),
                    agent_key: Some("global:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();

        let bad_create = rt
            .handle_kernel_tool(
                &parent.snapshot.task_id,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c1".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "bypass",
                        "directive": "bypass implicit",
                        "toAgentKey": proj_b_implicit,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!bad_create.ok);
        assert!(bad_create.output.contains("跨项目封装红线"));

        let bad_ticket = rt
            .handle_kernel_tool(
                &parent.snapshot.task_id,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c2".into(),
                    name: "ticket.create".into(),
                    arguments: mk_args(json!({
                        "projectId": proj_b,
                        "title": "bad ticket",
                        "assigneeAgentKey": proj_b_implicit,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!bad_ticket.ok);
        assert!(bad_ticket.output.contains("跨项目封装红线"));

        let bad_comm = rt
            .handle_kernel_tool(
                &parent.snapshot.task_id,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c3".into(),
                    name: "comm.send".into(),
                    arguments: mk_args(json!({
                        "toAgentKey": proj_b_implicit,
                        "subject": "hi",
                        "body": "direct ping",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!bad_comm.ok);
        assert!(bad_comm.output.contains("跨项目封装红线"));

        // 3. Cross-project task.create targeting :explicit succeeds, lands on :explicit, and keeps caller as creator_id
        let good_create = rt
            .handle_kernel_tool(
                &parent.snapshot.task_id,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c4".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "cross-project request",
                        "directive": "audit proj b",
                        "toAgentKey": proj_b_explicit,
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(good_create.ok, "expected ok, got: {}", good_create.output);
        let created_json: Value = serde_json::from_str(&good_create.output).unwrap();
        assert_eq!(created_json["agentKey"].as_str(), Some(proj_b_explicit.as_str()));
        assert_eq!(created_json["creatorId"].as_str(), Some("global:implicit"));

        // 4. Child handing back ownership (ReadyForReview) triggers parent wave wakeup in inspect_task_anomalies
        let p2 = rt
            .create_task(
                TaskCreateInput {
                    title: "Parent wave".into(),
                    directive: "dispatch child".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("global:ceo".into()),
                    initial_owner: Some("global:implicit".into()),
                    agent_key: Some("global:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let child = rt
            .create_task(
                TaskCreateInput {
                    title: "Child worker".into(),
                    directive: "do work".into(),
                    project_id: Some("global".into()),
                    parent_task_id: Some(p2.snapshot.task_id.clone()),
                    creator_id: Some("global:implicit".into()),
                    initial_owner: Some("global:worker-1".into()),
                    agent_key: Some("global:worker-1".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let handed = rt.return_ownership_to_creator(
            &child.snapshot.task_id,
            &child.snapshot,
            "global:worker-1",
            "succeeded",
            None,
            "done",
        );
        assert_eq!(handed.as_deref(), Some("global:implicit"));
        assert_eq!(
            rt.get_task(&child.snapshot.task_id).unwrap().snapshot.status,
            TaskStatus::ReadyForReview
        );
        let report = rt.inspect_task_anomalies();
        let woken = report["wokenParents"].as_array().unwrap();
        assert!(
            woken.iter().any(|v| v.as_str() == Some(p2.snapshot.task_id.as_str())),
            "ReadyForReview child must wake parent wave, got: {report}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn live_turn_exit_requires_summary_increments_checkpoint_and_advances_explicit_session() {
        let dir = std::env::temp_dir().join(format!("ha-rt-ckpt-sum-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let mk_args = |val: Value| -> BTreeMap<String, Value> {
            val.as_object()
                .cloned()
                .map(|m| m.into_iter().collect())
                .unwrap_or_default()
        };
        let t1 = rt
            .create_task(
                TaskCreateInput {
                    title: "交付闭环验证".into(),
                    directive: "验证关闭必增 checkpoint 且推进显式会话".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("global:ceo".into()),
                    agent_key: Some("global:ceo".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let tid1 = t1.snapshot.task_id.clone();

        // 1) `task.close` with empty summary MUST be rejected (no summary = cannot stop)
        let empty_close = rt
            .handle_kernel_tool(
                &tid1,
                &t1.snapshot,
                "global:ceo",
                &ha_types::ToolCall {
                    call_id: "c-empty-close".into(),
                    name: "task.close".into(),
                    arguments: mk_args(json!({ "taskId": tid1, "outcome": "succeeded", "summary": "   " })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!empty_close.ok, "empty summary task.close must be rejected");
        assert!(empty_close.output.contains("summary"));

        // 2) `close_task_by_actor` MUST increment checkpoint and append idempotent summary to CEO chat
        let closed = rt
            .close_task_by_actor(&tid1, "global:ceo", Some("已完成验证并交付最终摘要"))
            .unwrap();
        assert!(closed.snapshot.checkpoint.is_some());
        assert_eq!(
            closed.snapshot.checkpoint.as_ref().unwrap().summary,
            "已完成验证并交付最终摘要"
        );
        let chat = rt.read_chat_history(Some("global:ceo"));
        let conclusions: Vec<_> = chat
            .iter()
            .filter(|e| {
                e.data.get("taskId").and_then(|v| v.as_str()) == Some(tid1.as_str())
                    && e.data.get("isTaskConclusion").and_then(|v| v.as_bool()) == Some(true)
            })
            .collect();
        assert_eq!(conclusions.len(), 1, "explicit/CEO session must advance with 1 summary");

        // 3) `stop_task` MUST also increment checkpoint and advance CEO session with summary
        let t2 = rt
            .create_task(
                TaskCreateInput {
                    title: "中断收口验证".into(),
                    directive: "验证停止必出 summary".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("global:ceo".into()),
                    agent_key: Some("global:ceo".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let tid2 = t2.snapshot.task_id.clone();
        let stopped = rt.stop_task(&tid2, "用户主动停止").await.unwrap();
        assert!(stopped.snapshot.checkpoint.is_some());
        let chat2 = rt.read_chat_history(Some("global:ceo"));
        assert!(chat2.iter().any(|e| {
            e.data.get("taskId").and_then(|v| v.as_str()) == Some(tid2.as_str())
                && e.data.get("isTaskConclusion").and_then(|v| v.as_bool()) == Some(true)
        }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn framework_enforces_plan_worker_reviewer_contract_and_role_failover() {
        let dir = std::env::temp_dir().join(format!("ha-rt-contract-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let mk_args = |val: Value| -> BTreeMap<String, Value> {
            val.as_object()
                .cloned()
                .map(|m| m.into_iter().collect())
                .unwrap_or_default()
        };

        // 1) Parent Implicit task dispatches a read-only audit mistakenly labeled `worker` ->
        //    framework MUST force `Reviewer` role.
        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "主编排任务".into(),
                    directive: "完成功能修改".into(),
                    project_id: Some("global".into()),
                    creator_id: Some("global:ceo".into()),
                    initial_owner: Some("global:implicit".into()),
                    agent_key: Some("global:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let pid = parent.snapshot.task_id.clone();

        // 1) Parent Implicit task dispatches a Planner first (satisfying Planner -> Worker contract),
        //    then an explicit Reviewer (`subagentRole="reviewer"`) and a write-scoped Worker.
        let plan_res = rt
            .handle_kernel_tool(
                &pid,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c-plan-first".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "制定核心算子修复计划",
                        "directive": "产出执行合同",
                        "subagentRole": "planner",
                        "writeScope": [],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(plan_res.ok, "planner dispatch must succeed: {}", plan_res.output);
        let plan_tid = serde_json::from_str::<Value>(&plan_res.output).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let _ = rt.close_task_by_actor(&plan_tid, "global:implicit", Some("计划合同已完成"));

        let rev_res = rt
            .handle_kernel_tool(
                &pid,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c-rev-classify".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "P1a 只读复核：验证算子边界",
                        "directive": "独立复核代码改动",
                        "subagentRole": "reviewer",
                        "writeScope": [],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev_res.ok, "got: {}", rev_res.output);
        let rev_json: Value = serde_json::from_str(&rev_res.output).unwrap();
        let rev_tid = rev_json["taskId"].as_str().unwrap().to_string();
        assert_eq!(
            rt.get_task(&rev_tid).unwrap().snapshot.subagent_role,
            Some(ha_types::SubagentRole::Reviewer),
            "explicit reviewer subagentRole must be preserved"
        );

        // 2) Dispatch a write-scoped worker -> `turn.end(succeeded)` MUST be rejected until Reviewer completes!
        let w_res = rt
            .handle_kernel_tool(
                &pid,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c-write-worker".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "实现核心算子",
                        "directive": "修改 src/lib.rs",
                        "subagentRole": "worker",
                        "writeScope": ["src/lib.rs"],
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(w_res.ok);
        let w_json: Value = serde_json::from_str(&w_res.output).unwrap();
        let w_tid = w_json["taskId"].as_str().unwrap().to_string();

        // 2a) While worker + reviewer children are in-flight, parent `turn.end` MUST succeed
        //     to enter Delegated Standby (NEVER deadlock waiting on its own running reviewer!).
        let standby_end = rt
            .handle_kernel_tool(
                &pid,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c-standby-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "已派发 worker 与 reviewer，进入待命等待回执",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(
            standby_end.ok,
            "turn.end while children are in-flight must enter Delegated Standby, got: {}",
            standby_end.output
        );
        assert_ne!(
            rt.get_task(&pid).unwrap().snapshot.status,
            TaskStatus::ReadyForReview,
            "standby turn.end must not prematurely mark parent ReadyForReview"
        );

        // Complete the worker child so only reviewer outcome governs final completion
        let _ = rt.close_task_by_actor(&w_tid, "global:implicit", Some("已修改 src/lib.rs"));

        // 3) Reviewer rejection (`outcome="failed"`) MUST bounce directly back to parent
        //    WITHOUT creating a human PendingApproval (never enters Approval Inbox), and MUST NOT pass gate!
        let rev_snap = rt.get_task(&rev_tid).unwrap().snapshot;
        let rev_rej = rt
            .handle_kernel_tool(
                &rev_tid,
                &rev_snap,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c-rev-reject".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "failed",
                        "summary": "发现阻断项，审查不通过，退回修订",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev_rej.ok, "reviewer rejection turn.end must succeed: {}", rev_rej.output);
        let rev_after_rej = rt.get_task(&rev_tid).unwrap();
        assert!(
            rev_after_rej.snapshot.pending_approval.is_none(),
            "rejected reviewer MUST NOT create a human approval in Approval Inbox"
        );
        assert_ne!(
            rev_after_rej.snapshot.status,
            TaskStatus::Blocked,
            "rejected reviewer MUST bounce back to parent, not block on human approval"
        );

        // 3b) Now that no children are in-flight and NO `ok` ReviewReceipt exists,
        //     attempting final `turn.end(succeeded)` on parent MUST be rejected by ReviewReceipt gate!
        let parent_after_rej = rt.get_task(&pid).unwrap().snapshot;
        let blocked_end = rt
            .handle_kernel_tool(
                &pid,
                &parent_after_rej,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c-early-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "试图在 reviewer 驳回后直接结束",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!blocked_end.ok, "final turn.end without ok ReviewReceipt must be rejected");
        assert!(blocked_end.output.contains("reviewer"));

        // 4) Complete the reviewer with ok via `turn.end` ->
        //    MUST succeed on first try and automatically mint runtime `ReviewReceipt(ok)` on parent!
        let rev_snap2 = rt.get_task(&rev_tid).unwrap().snapshot;
        let rev_end = rt
            .handle_kernel_tool(
                &rev_tid,
                &rev_snap2,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c-rev-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "独立复核通过",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(rev_end.ok, "reviewer subagent turn.end must succeed on first try: {}", rev_end.output);
        let _ = rt.close_task_by_actor(&rev_tid, "global:implicit", Some("独立复核通过"));
        let allowed_end = rt
            .handle_kernel_tool(
                &pid,
                &parent.snapshot,
                "global:implicit",
                &ha_types::ToolCall {
                    call_id: "c-valid-end".into(),
                    name: "turn.end".into(),
                    arguments: mk_args(json!({
                        "outcome": "succeeded",
                        "summary": "已完成编码与独立审查",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(allowed_end.ok, "turn.end after completed reviewer must succeed: {}", allowed_end.output);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn same_project_ticket_create_wakes_implicit_assignee() {
        let dir = std::env::temp_dir().join(format!(
            "ha-same-proj-tkt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let rec = rt
            .create_structured_ticket(
                ha_types::DEFAULT_GLOBAL_PROJECT_ID,
                "task",
                "补第 5 测试并独立 review",
                "按用户指令执行补测、独立审查与 push/PR",
                Some("global:implicit"),
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
            )
            .expect("same-project ticket.create should succeed");
        let linked_tid = rec
            .linked_task_id
            .clone()
            .expect("same-project ticket assigned to implicit MUST create and bind a task");
        let task = rt.get_task(&linked_tid).expect("linked task must exist");
        assert_eq!(task.snapshot.current_owner.as_deref(), Some("global:implicit"));
        assert_eq!(task.snapshot.ticket_id.as_deref(), Some(rec.ticket_id.as_str()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn orphan_ready_for_review_subagent_falls_back_to_explicit() {
        let dir = std::env::temp_dir().join(format!(
            "ha-orphan-rfr-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "已关闭父任务".into(),
                    directive: "parent".into(),
                    project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
                    initial_owner: Some("global:implicit".into()),
                    agent_key: Some("global:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let child = rt
            .create_task(
                TaskCreateInput {
                    title: "孤儿子任务".into(),
                    directive: "child".into(),
                    project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    creator_id: Some("global:implicit".into()),
                    initial_owner: Some("global:implicit".into()),
                    agent_key: Some("global:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        // Close parent first, then leave child in ReadyForReview owned by implicit
        let _ = rt.close_task_by_actor(&parent.snapshot.task_id, "admin", Some("parent closed"));
        let handed = ha_operators::task_ops::task_handoff_op(
            &rt.store,
            &child.snapshot.task_id,
            "global:implicit",
            "global:implicit",
            child.snapshot.owner_epoch,
            TaskStage::ReadyForReview,
            Some("orphan_child_return"),
            Some("孤儿子任务已完成，等待接管"),
        )
        .unwrap();
        rt.state
            .write()
            .unwrap()
            .tasks
            .insert(child.snapshot.task_id.clone(), handed);

        let res = rt.inspect_task_anomalies();
        let woken = res["wokenReviewers"].as_array().unwrap();
        assert!(
            woken.iter().any(|v| v.as_str() == Some(child.snapshot.task_id.as_str())),
            "orphan ReadyForReview child must be woken: {res}"
        );
        let after = rt.get_task(&child.snapshot.task_id).unwrap();
        assert_eq!(
            after.snapshot.current_owner.as_deref(),
            Some(ha_types::DEFAULT_CEO_AGENT_KEY),
            "orphan child must fall back to registered Explicit/CEO hub"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn orphan_open_ticket_without_linked_task_wakes_explicit_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "ha-orphan-tkt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // Append a legacy-style Open ticket with no linkedTaskId directly into tickets.jsonl
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut data = BTreeMap::new();
        data.insert("ticketId".into(), Value::String("tkt-orphan-0001".into()));
        data.insert("projectId".into(), Value::String(ha_types::DEFAULT_GLOBAL_PROJECT_ID.into()));
        data.insert("kind".into(), Value::String("task".into()));
        data.insert("title".into(), Value::String("丢失的孤儿工单".into()));
        data.insert("description".into(), Value::String("应自动兜底唤醒显式 Agent".into()));
        data.insert("status".into(), Value::String("open".into()));
        data.insert("assigneeAgentKey".into(), Value::String("global:implicit".into()));
        data.insert("fromAgentKey".into(), Value::String(ha_types::DEFAULT_CEO_AGENT_KEY.into()));
        data.insert("createdAt".into(), Value::String(now.clone()));
        data.insert("updatedAt".into(), Value::String(now));
        rt.store
            .append(&rt.tickets_journal_path(), "ticket.created", data)
            .unwrap();

        let res = rt.inspect_task_anomalies();
        let woken = res["wokenOrphanTickets"].as_array().unwrap();
        assert!(
            woken.iter().any(|v| v.as_str() == Some("tkt-orphan-0001")),
            "orphan open ticket must be recovered: {res}"
        );
        let updated = rt
            .list_structured_tickets(None)
            .into_iter()
            .find(|t| t.ticket_id == "tkt-orphan-0001")
            .unwrap();
        assert_eq!(updated.status, ha_types::TicketStatus::InProgress);
        assert!(updated.linked_task_id.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn explicit_accepts_multiple_concurrent_user_requests_without_hijacking_running_implicit() {
        let dir = std::env::temp_dir().join(format!(
            "ha-explicit-conc-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo-proj");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("demo-proj", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key =
            ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);

        // Pre-existing running implicit task in this project
        let running_imp = rt
            .create_task(
                TaskCreateInput {
                    title: "U2-A 收尾".into(),
                    directive: "原有在途隐式任务".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();

        // User sends request #1 to Explicit Agent -> creates/uses Explicit Main Session (never hijacks running implicit)
        let r1 = rt
            .receive_chat("继续扫400和502问题，依次报bug修复", Some(&explicit_key), None, vec![])
            .await
            .expect("first request must be accepted");
        let t1 = r1["task"]["taskId"]
            .as_str()
            .or_else(|| r1["task"]["snapshot"]["taskId"].as_str())
            .expect("r1 taskId")
            .to_string();
        assert_ne!(t1, running_imp.snapshot.task_id, "must not hijack running implicit task");

        // Simulate Explicit Main Session currently active (busy processing request #1),
        // then user sends request #2 -> under default Queue mode, MUST enqueue into editable
        // composer queue (never hijacking running implicit), and auto-flush once idle.
        rt.write_state().active.insert(t1.clone());
        let r2 = rt
            .receive_chat("顺便检查缓存命中率统计接口", Some(&explicit_key), None, vec![])
            .await
            .expect("second concurrent request must be queued cleanly");
        assert_eq!(r2["decision"]["kind"].as_str(), Some("queued"));
        let qid = r2["queuedItem"]["id"].as_str().expect("queued item id").to_string();
        let edited = rt
            .edit_queued_prompt(&qid, "顺便检查缓存命中率与延迟统计接口")
            .expect("queued prompt must be editable before flush");
        assert!(edited.text.contains("延迟统计"));
        rt.write_state().active.remove(&t1);
        rt.flush_queued_prompts_if_agent_idle(&explicit_key).await;
        assert!(
            rt.list_queued_prompts(Some(&explicit_key)).is_empty(),
            "queued prompts must drain automatically once Explicit agent becomes idle"
        );

        // Explicit Agent (as router) MUST be allowed to dispatch multiple independent tasks
        // concurrently to `:implicit` via `task.create` even while an earlier child is live.
        let exp_snap = rt.get_task(&t1).unwrap().snapshot;
        let mk_args = |val: Value| -> BTreeMap<String, Value> {
            val.as_object()
                .cloned()
                .map(|m| m.into_iter().collect())
                .unwrap_or_default()
        };
        let d1 = rt
            .handle_kernel_tool(
                &t1,
                &exp_snap,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: "c-exp-route-1".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "排查 400 与 502 错误",
                        "directive": "逐项复现并修复 400/502",
                        "taskKind": "debug",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(d1.ok, "first router dispatch must succeed: {}", d1.output);
        let d2 = rt
            .handle_kernel_tool(
                &t1,
                &exp_snap,
                &explicit_key,
                &ha_types::ToolCall {
                    call_id: "c-exp-route-2".into(),
                    name: "task.create".into(),
                    arguments: mk_args(json!({
                        "title": "核查缓存命中率统计接口",
                        "directive": "核查 /api/stats/usage 过滤参数",
                        "taskKind": "search",
                    })),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(d2.ok, "second concurrent router dispatch must NOT be blocked by has_live_children: {}", d2.output);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn implicit_terminal_provider_failure_wakes_explicit_and_subagent_failure_requeues_active_parent() {
        let dir = std::env::temp_dir().join(format!(
            "ha-prov-fail-wake-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo-proj");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("demo-proj", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key =
            ha_types::agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);

        // 1) Top-level Implicit task (parent_task_id: None) hits terminal provider failure ->
        //    MUST immediately wake Explicit Agent (creating/reusing Explicit's Main Session).
        let imp_task = rt
            .create_task(
                TaskCreateInput {
                    title: "隐式主任务".into(),
                    directive: "执行修复".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let tried = std::collections::HashSet::new();
        rt.escalate_terminal_task_failure(
            &imp_task.snapshot.task_id,
            &imp_task.snapshot,
            &implicit_key,
            "codex-oauth",
            "k1",
            "gpt-6.2-sol",
            "provider.502",
            "主备 Provider 均失败",
            &[],
            &tried,
            None,
        );
        let woke_explicit = rt.read_state().tasks.values().any(|t| {
            t.agent_key.as_deref() == Some(explicit_key.as_str())
                && t.directive.contains("隐式执行 Provider 失败上报")
        });
        assert!(
            woke_explicit,
            "terminal provider failure on Implicit task MUST wake Explicit Agent (no dead-wait)"
        );

        // 2) Subagent fails while parent Implicit task is currently active ->
        //    MUST mark `pending_requeue` on parent Implicit task.
        let sub_task = rt
            .create_task(
                TaskCreateInput {
                    title: "Planner 子任务".into(),
                    directive: "调研根因".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(imp_task.snapshot.task_id.clone()),
                    creator_id: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Planner),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        rt.write_state()
            .active
            .insert(imp_task.snapshot.task_id.clone());
        rt.escalate_terminal_task_failure(
            &sub_task.snapshot.task_id,
            &sub_task.snapshot,
            &implicit_key,
            "codex-oauth",
            "k1",
            "gpt-6.2-sol",
            "provider.502",
            "Planner Provider 失败",
            &[],
            &tried,
            None,
        );
        assert!(
            rt.read_state()
                .pending_requeue
                .contains(&imp_task.snapshot.task_id),
            "subagent provider failure while parent Implicit is active MUST mark pending_requeue"
        );
        rt.write_state()
            .active
            .remove(&imp_task.snapshot.task_id);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_turn_context_persists_across_restart_and_clears_on_terminal() {
        let dir = std::env::temp_dir().join(format!("ha-live-ctx-restart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = ha_config::resolve_kernel_config(None);
        cfg.data_root = dir.clone();
        cfg.provider_mode = "fake".into();
        let rt = KernelRuntime::new(cfg, true);

        let tid = "task-restart-resume-1";
        let ctx = LiveTurnContext {
            holder: "proj-x:implicit".into(),
            role: ConsoleAgentRole::Implicit,
            workspace_cwd: Some("/tmp/ws".into()),
            checkpoint_count: 1,
            seen_journal_len: 4,
            messages: vec![
                ha_types::ModelMessage {
                    role: ha_types::MessageRole::System,
                    content: "SYS_PREFIX".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                ha_types::ModelMessage {
                    role: ha_types::MessageRole::User,
                    content: "directive".into(),
                    images: vec![],
                    tool_calls: vec![],
                    tool_call_id: None,
                },
                // Trailing unpaired assistant tool call must be stripped on save
                ha_types::ModelMessage {
                    role: ha_types::MessageRole::Assistant,
                    content: String::new(),
                    images: vec![],
                    tool_calls: vec![ha_types::ToolCall {
                        call_id: "c-unpaired".into(),
                        name: "shell".into(),
                        arguments: BTreeMap::new(),
                    }],
                    tool_call_id: None,
                },
            ],
        };
        rt.save_live_turn_context(tid, ctx);
        assert!(rt.live_turn_context_path(tid).is_file());

        // Simulate daemon restart by clearing in-memory map
        rt.write_state().live_turn_contexts.clear();
        let restored = rt
            .take_live_turn_context(tid)
            .expect("must restore persisted LiveTurnContext from disk after restart");
        assert_eq!(restored.messages.len(), 2, "unpaired trailing tool_call must be stripped");
        assert_eq!(restored.messages[0].content, "SYS_PREFIX");
        assert_eq!(restored.seen_journal_len, 4);

        // Terminal clear removes both memory and disk file
        rt.clear_live_turn_context(tid);
        assert!(!rt.live_turn_context_path(tid).exists());
        assert!(rt.take_live_turn_context(tid).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn detect_stalled_active_tasks_does_not_deadlock_on_hub_wakeup() {
        let dir = std::env::temp_dir().join(format!("ha-stall-deadlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = ha_config::resolve_kernel_config(None);
        cfg.data_root = dir.clone();
        cfg.provider_mode = "fake".into();
        let rt = KernelRuntime::new(cfg, true);

        let created = rt
            .create_task(
                TaskCreateInput {
                    title: "stalled worker task".into(),
                    directive: "test".into(),
                    project_id: Some("gp-mvp".into()),
                    creator_id: Some("gp-mvp:ceo".into()),
                    initial_owner: Some("gp-mvp:implicit".into()),
                    agent_key: Some("gp-mvp:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let tid = created.snapshot.task_id;
        let future_now = chrono::Utc::now() + chrono::Duration::seconds(900);
        {
            let mut st = rt.write_state();
            if let Some(snap) = st.tasks.get_mut(&tid) {
                snap.status = TaskStatus::Running;
                snap.stage = Some(TaskStage::Executing);
            }
            st.active.insert(tid.clone());
            // Set prior stall count to 2 so attempt 3 escalates to explicit hub wakeup.
            st.patrol_woken_parents
                .insert(format!("stall-count:{tid}"), "2".into());
        }

        let handle = tokio::runtime::Handle::current();
        let (tx, rx) = std::sync::mpsc::channel();
        let rt_clone = Arc::clone(&rt);
        std::thread::spawn(move || {
            let _guard = handle.enter();
            let alerted = rt_clone.detect_stalled_active_tasks_at(300, future_now);
            let _ = tx.send(alerted);
        });
        let alerted = rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("detect_stalled_active_tasks_at must not deadlock on self.state RwLock");
        assert!(alerted.contains(&tid));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_origin_anchor_walks_parent_chain_to_root_task() {
        let dir = std::env::temp_dir().join(format!("ha-origin-anchor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = ha_config::resolve_kernel_config(None);
        cfg.data_root = dir.clone();
        cfg.provider_mode = "fake".into();
        let rt = KernelRuntime::new(cfg, true);

        let root = rt
            .create_task(
                TaskCreateInput {
                    title: "简单巡检脚本".into(),
                    directive: "只写一个轻量自检脚本，发现异常上报".into(),
                    project_id: Some("gp-mvp".into()),
                    creator_id: Some("gp-mvp:ceo".into()),
                    initial_owner: Some("gp-mvp:explicit".into()),
                    agent_key: Some("gp-mvp:explicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let child = rt
            .create_task(
                TaskCreateInput {
                    title: "Planner 拆解".into(),
                    directive: "制定最小执行计划".into(),
                    project_id: Some("gp-mvp".into()),
                    parent_task_id: Some(root.snapshot.task_id.clone()),
                    creator_id: Some("gp-mvp:explicit".into()),
                    initial_owner: Some("gp-mvp:implicit".into()),
                    agent_key: Some("gp-mvp:implicit".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let anchor = rt
            .resolve_origin_anchor_for_task(&child.snapshot.task_id)
            .expect("must resolve root origin anchor");
        assert!(anchor.contains(&root.snapshot.task_id));
        assert!(anchor.contains("简单巡检脚本"));
        assert!(anchor.contains("只写一个轻量自检脚本"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unauthenticated_codex_oauth_is_not_routable_and_falls_back_to_rcc_default() {
        let dir = std::env::temp_dir().join(format!("ha-provider-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = ha_config::resolve_kernel_config(None);
        cfg.data_root = dir.clone();
        cfg.provider_mode = "fake".into();
        let rt = KernelRuntime::new(cfg, true);

        {
            let mut st = rt.write_state();
            st.provider_pool.insert(
                "codex-oauth".into(),
                ha_config::ProviderPoolEntry {
                    id: "codex-oauth".into(),
                    kind: "codex-oauth".into(),
                    label: Some("Unauthed Codex".into()),
                    protocol: Some("codex-responses".into()),
                    base_url: Some("https://chatgpt.com/backend-api".into()),
                    api_key: None,
                    model: Some("gpt-5.4".into()),
                    models: vec!["gpt-5.4".into()],
                    headers: BTreeMap::new(),
                    timeout_ms: None,
                    effort: None,
                    prompt_mode: None,
                    custom_system_prompt: None,
                    profile: None,
                    enabled: true,
                },
            );
            st.provider_pool.insert(
                "rcc-responses".into(),
                ha_config::ProviderPoolEntry {
                    id: "rcc-responses".into(),
                    kind: "http".into(),
                    label: Some("RCC Responses".into()),
                    protocol: Some("responses".into()),
                    base_url: Some("http://100.66.1.82:4444".into()),
                    api_key: None,
                    model: Some("deepseek-v4.1-flash".into()),
                    models: vec!["deepseek-v4.1-flash".into()],
                    headers: BTreeMap::new(),
                    timeout_ms: Some(120000),
                    effort: None,
                    prompt_mode: None,
                    custom_system_prompt: None,
                    profile: None,
                    enabled: true,
                },
            );
            st.default_provider_id = Some("rcc-responses".into());
            st.default_model_id = Some("deepseek-v4.1-flash".into());
        }

        assert!(!rt.is_provider_auth_and_probe_routable("codex-oauth"));
        assert!(rt.is_provider_auth_and_probe_routable("rcc-responses"));

        // Setting unauthenticated codex-oauth as default must be rejected
        let reject = rt
            .validate_provider_routing_with_probe(Some("codex-oauth"), &BTreeMap::new())
            .await;
        assert!(reject.is_err(), "unauthenticated codex-oauth must be rejected");

        // Unauthenticated codex-oauth task automatically falls back to default (rcc-responses)
        let mut snap = rt
            .create_task(
                TaskCreateInput {
                    title: "probe gate test".into(),
                    directive: "check fallback".into(),
                    project_id: Some("gp-mvp".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap()
            .snapshot;
        snap.provider_id = Some("codex-oauth".into());
        let ep = rt.resolve_live_endpoint_for_task(&snap).await.unwrap();
        assert_eq!(ep.base_url, "http://100.66.1.82:4444");
        assert_eq!(ep.model, "deepseek-v4.1-flash");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unconfigured_global_provider_returns_explicit_error_without_hardcoded_url() {
        let dir = std::env::temp_dir().join(format!("ha-no-hardcode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        cfg.provider_mode = "rcc".into();
        assert!(
            cfg.default_endpoint.base_url.is_empty(),
            "unconfigured config must NOT hardcode 127.0.0.1:4444"
        );
        assert!(
            cfg.provider_pool.is_empty(),
            "unconfigured config must NOT seed phantom providers"
        );
        let rt = KernelRuntime::new(cfg, true);

        let intake_err = rt.resolve_live_intake_endpoint_with_meta("global:ceo").await;
        assert!(
            intake_err.is_err(),
            "unconfigured global provider must return explicit error on intake"
        );
        let snap = rt
            .create_task(
                TaskCreateInput {
                    title: "no provider test".into(),
                    directive: "must fail cleanly".into(),
                    project_id: Some("gp-mvp".into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap()
            .snapshot;
        let task_err = rt.resolve_live_endpoint_for_task(&snap).await;
        assert!(
            task_err.is_err(),
            "unconfigured global provider must return explicit error on task turn"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn min_necessity_fast_tier_depth_reject_and_bug_severity_guards() {
        let dir = std::env::temp_dir().join(format!(
            "ha-min-nec-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("proj-a");
        let other_dir = dir.join("proj-b");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::create_dir_all(&other_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("proj-a", &proj_dir.display().to_string());
        let other_ws = rt.create_workspace("proj-b", &other_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();
        let other_proj_id = other_ws.projects[0].id.clone();
        let implicit_key = format!("{proj_id}:implicit");
        let other_explicit = format!("{other_proj_id}:explicit");

        let fast_parent = rt
            .create_task(
                TaskCreateInput {
                    title: "小改动直通任务".into(),
                    directive: "只改单文件配置".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(format!("{proj_id}:explicit")),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Fast),
                    write_scope: vec!["src/main.rs".into()],
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        assert!(!rt.task_requires_plan_and_review(&fast_parent.snapshot.task_id));
        let fast_worker_res = rt
            .handle_kernel_tool(
                &fast_parent.snapshot.task_id,
                &fast_parent.snapshot,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "tc-fast-worker".into(),
                    name: "task.create".into(),
                    arguments: serde_json::from_value(serde_json::json!({
                        "title": "小修单文件 Worker",
                        "directive": "修改 3 行代码",
                        "subagentRole": "worker",
                        "gateTier": "fast",
                        "writeScope": ["src/main.rs"]
                    })).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(fast_worker_res.ok, "{}", fast_worker_res.output);

        let complex_parent = rt
            .create_task(
                TaskCreateInput {
                    title: "复杂架构改造".into(),
                    directive: "跨模块改造".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(format!("{proj_id}:explicit")),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    task_kind: Some(ha_types::TaskKind::Coding),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        assert!(rt.task_requires_plan_and_review(&complex_parent.snapshot.task_id));
        let blocked_worker = rt
            .handle_kernel_tool(
                &complex_parent.snapshot.task_id,
                &complex_parent.snapshot,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "tc-complex-worker".into(),
                    name: "task.create".into(),
                    arguments: serde_json::from_value(serde_json::json!({
                        "title": "未规划直接写代码",
                        "directive": "直接改",
                        "subagentRole": "worker",
                        "writeScope": ["src/a.rs", "src/b.rs"]
                    })).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!blocked_worker.ok && blocked_worker.output.contains("Planner 合同门禁拒绝"));

        let cross_res = rt
            .handle_kernel_tool(
                &complex_parent.snapshot.task_id,
                &complex_parent.snapshot,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "tc-cross-proj".into(),
                    name: "task.create".into(),
                    arguments: serde_json::from_value(serde_json::json!({
                        "title": "跨项目修沙箱",
                        "directive": "修其他项目",
                        "toAgentKey": other_explicit,
                    })).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!cross_res.ok && cross_res.output.contains("跨项目元任务递归拦截"));

        // 4) Leaf subagent (worker/planner/reviewer) is strictly forbidden from spawning sub-workers
        let leaf_worker = rt
            .create_task(
                TaskCreateInput {
                    title: "LeafWorker".into(),
                    directive: "只做叶子执行".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(complex_parent.snapshot.task_id.clone()),
                    creator_id: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let leaf_spawn_blocked = rt
            .handle_kernel_tool(
                &leaf_worker.snapshot.task_id,
                &leaf_worker.snapshot,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "tc-leaf-subworker".into(),
                    name: "task.create".into(),
                    arguments: serde_json::from_value(serde_json::json!({
                        "title": "禁止 Worker 派生 sub-worker",
                        "directive": "子任务",
                        "subagentRole": "worker"
                    })).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!leaf_spawn_blocked.ok && leaf_spawn_blocked.output.contains("叶子执行者边界红线"));

        // 4b) Non-leaf orchestrator nesting depth cap (MAX_SUBTASK_DEPTH = 2)
        let lvl1 = rt
            .create_task(
                TaskCreateInput {
                    title: "L1".into(),
                    directive: "L1".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(complex_parent.snapshot.task_id.clone()),
                    creator_id: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let lvl2 = rt
            .create_task(
                TaskCreateInput {
                    title: "L2".into(),
                    directive: "L2".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(lvl1.snapshot.task_id.clone()),
                    creator_id: Some(implicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        let depth_blocked = rt
            .handle_kernel_tool(
                &lvl2.snapshot.task_id,
                &lvl2.snapshot,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "tc-depth-3".into(),
                    name: "task.create".into(),
                    arguments: serde_json::from_value(serde_json::json!({
                        "title": "L3 过深嵌套",
                        "directive": "继续拆",
                        "subagentRole": "planner"
                    })).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!depth_blocked.ok && depth_blocked.output.contains("子任务嵌套深度熔断"));

        let p2_bug = rt
            .handle_kernel_tool(
                &complex_parent.snapshot.task_id,
                &complex_parent.snapshot,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "tc-p2-bug".into(),
                    name: "bug.create".into(),
                    arguments: serde_json::from_value(serde_json::json!({
                        "title": "旁支注释措辞小问题",
                        "description": "不影响主线",
                        "severity": "P2",
                        "source": "reviewer"
                    })).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(p2_bug.ok);
        let p2_val: serde_json::Value = serde_json::from_str(&p2_bug.output).unwrap();
        assert_eq!(p2_val["severity"], "P2");
        assert_eq!(p2_val["blocking"], false);

        let p1_bug = rt
            .handle_kernel_tool(
                &complex_parent.snapshot.task_id,
                &complex_parent.snapshot,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "tc-p1-bug".into(),
                    name: "bug.create".into(),
                    arguments: serde_json::from_value(serde_json::json!({
                        "title": "主线核心崩溃",
                        "description": "阻断交付",
                        "severity": "P1",
                        "source": "test"
                    })).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(p1_bug.ok);
        let p1_val: serde_json::Value = serde_json::from_str(&p1_bug.output).unwrap();
        assert_eq!(p1_val["severity"], "P1");
        assert_eq!(p1_val["blocking"], true);

        let mut rejected_snap = complex_parent.snapshot.clone();
        for idx in 1..=2 {
            rejected_snap.review_receipts.push(ha_types::ReviewReceipt {
                receipt_id: format!("rev-rej-{idx}"),
                reviewer_task_id: format!("task-rev-{idx}"),
                reviewer_agent_key: implicit_key.clone(),
                reviewer_provider: None,
                reviewer_model: None,
                verdict: "rejected".into(),
                summary: "rejected".into(),
                issued_at: chrono::Utc::now().to_rfc3339(),
            });
        }
        let spin_blocked = rt
            .handle_kernel_tool(
                &rejected_snap.task_id,
                &rejected_snap,
                &implicit_key,
                &ha_types::ToolCall {
                    call_id: "tc-spin-3".into(),
                    name: "task.create".into(),
                    arguments: serde_json::from_value(serde_json::json!({
                        "title": "第3轮自旋规划",
                        "directive": "继续重规划",
                        "subagentRole": "planner"
                    })).unwrap(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(!spin_blocked.ok && spin_blocked.output.contains("审查打回次数熔断"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
