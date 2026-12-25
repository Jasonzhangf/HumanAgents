//! Owns the runtime state and orchestration of HumanAgent tasks and execution turns.
//! `KernelRuntime` composes lifecycle, dispatch, turn, recovery, and edge modules.
//! Domain contracts, pure operators, and journal storage remain in their own crates;
//! edge adapters reach orchestration through `KernelRuntime`.
pub mod plugins;
use std::path::PathBuf;
mod boot_graph;
mod boot_recovery;
pub mod bugs;
mod checkpoint_mgmt;
pub mod chat_sessions;
pub mod compactor;
pub mod cluster;
pub mod codex_oauth;
mod escalation;
mod image_gen;
mod design;
mod intake;
pub mod inbox;
pub mod hot_override;
pub mod mcp;
pub mod pause_control;
pub mod platform;
pub mod topology;
mod dispatch;
mod memory;
pub mod patrol_jobs;
pub mod patrol_pool;
mod policy_overrides;
pub mod provider_health;
pub mod stats;
pub mod storage;
pub mod system_metrics;
pub mod task_archive;
pub mod tech_master_evolution;
mod browser_bridge;
pub mod cua_bridge;
pub mod tickets;
mod turn_loop;
mod workspace;
mod zterm_bridge;
mod review_gate;
mod runtime_helpers;
pub mod task_lifecycle;
pub mod provider_router;
mod swarm_board;
mod patrol_timer_runtime;
mod managed_exec;
mod projection;

pub use boot_recovery::StartupInferenceGateState;
pub use intake::ChatReceiveRequest;
pub use escalation::ApprovalInboxQueryHandle;
pub use runtime_helpers::{adaptive_host_profile, detect_host_memory_mb};
pub use tickets::{apply_ticket_journal_entry, fold_ticket_journal, TicketProjection};
pub use turn_loop::AgentDebugContextProjection;
pub use patrol_timer_runtime::{PatrolSubscription, PatrolTickOutcome, TimerScheduleRecord};
pub use projection::{
    AgentNode, CallChainStallDiagnosis, ProjectCenterOptions, ProjectNode, ProjectedTask,
    TaskLiveStats, WorkspaceNode, WorkspaceRegistry, DEFAULT_STALL_SUSPECT_SECS,
};
pub use task_lifecycle::CreateTrustLevel;
pub use workspace::EnqueuePromptRequest;

use crate::workspace::{load_or_init_workspaces, load_runtime_settings, write_file_atomic};
use ha_config::KernelRuntimeConfig;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::{
    task_create_op, task_handoff_op, TaskCreateInput,
};
use ha_store::JsonlStore;
use ha_types::{
    AgentRuntimeStatus, ConsoleAgentRole, ImageAttachment, KernelError, ProjectConcurrencyConfig,
    SandboxMode, SseFrame, SseReplayRing, TaskSnapshot, TaskStage, TaskStatus,
    SSE_REPLAY_RING_CAPACITY,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio::sync::{broadcast, watch, Notify};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalAuditAdvice {
    pub status: String,
    pub verdict: String,
    pub advice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_task_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveIntakeRecord {
    pub request_id: String,
    pub agent_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub project_id: String,
    pub text: String,
    pub stage: String,
    pub attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveTurnContext {
    #[serde(default)]
    pub(crate) inbox: Option<inbox::InboxNotices>,
    pub(crate) holder: String,
    pub(crate) role: ConsoleAgentRole,
    pub(crate) workspace_cwd: Option<String>,
    pub(crate) checkpoint_count: usize,
    pub(crate) seen_journal_len: usize,
    #[serde(default)]
    pub(crate) seen_goal_patch_seq: u64,
    #[serde(default)]
    pub(crate) folded_goal_patch_seq: u64,
    pub(crate) messages: Vec<ha_types::ModelMessage>,
}

#[derive(Debug, Clone)]
pub struct PendingContextReset {
    pub reason: &'static str,
    pub target_checkpoint_id: String,
    pub reminder_message: Option<String>,
}

pub(crate) struct RuntimeState {
    pub(crate) tasks: HashMap<String, Arc<TaskSnapshot>>,
    pub(crate) active: HashSet<String>,
    pub(crate) active_started_at: HashMap<String, chrono::DateTime<chrono::Utc>>,
    pub(crate) queue: VecDeque<String>,
    pub(crate) pending_requeue: HashSet<String>,
    pub(crate) last_notification_wake_at: HashMap<String, Instant>,
    pub(crate) pending_coalesced_wakes: HashMap<String, tokio::task::AbortHandle>,
    pub(crate) recent_turn_starts: HashMap<String, VecDeque<i64>>,
    pub(crate) abort_txs: HashMap<String, watch::Sender<bool>>,
    pub(crate) design_abort_txs: HashMap<String, watch::Sender<bool>>,
    pub(crate) done_notifies: HashMap<String, Arc<Notify>>,
    pub(crate) project_overrides: HashMap<String, ProjectConcurrencyConfig>,
    pub(crate) workspaces: WorkspaceRegistry,
    pub(crate) sandbox_mode: SandboxMode,
    pub(crate) playground_dir: PathBuf,
    pub(crate) save_success_logs: bool,
    pub(crate) busy_input_mode: ha_types::BusyInputMode,
    pub(crate) memory_audit_trigger_mode: ha_types::MemoryAuditTriggerMode,
    pub(crate) stats_timezone: String,
    pub(crate) queued_prompts: Vec<ha_types::QueuedPromptItem>,
    pub(crate) flushing_user_fifo_agents: HashSet<String>,
    pub(crate) agent_inbox: Vec<ha_types::AgentInboxItem>,
    pub(crate) patrol_woken_parents: HashMap<String, String>,
    pub(crate) patrol_subscriptions: HashMap<String, PatrolSubscription>,
    pub(crate) patrol_jobs: HashMap<String, ha_types::PatrolJob>,
    pub(crate) safety_guard: ha_types::SafetyGuardConfig,
    pub(crate) policy_overrides: ha_operators::fsm::RuntimePolicyTableOverride,
    pub(crate) pending_timers: HashMap<String, TimerScheduleRecord>,
    pub(crate) managed_exec_jobs: HashMap<String, ha_types::ManagedExecJobRecord>,
    pub(crate) managed_exec_abort_txs: HashMap<String, watch::Sender<bool>>,
    pub(crate) managed_exec_timeout_txs: HashMap<String, watch::Sender<u64>>,
    pub(crate) managed_exec_coalesce_timers: HashMap<String, tokio::task::AbortHandle>,
    pub(crate) agent_idle_since: HashMap<String, tokio::time::Instant>,
    pub(crate) provider_pool: BTreeMap<String, ha_config::ProviderPoolEntry>,
    pub(crate) provider_health: BTreeMap<String, ha_operators::provider_health_op::ProviderHealthState>,
    pub(crate) subagent_defaults: BTreeMap<String, ha_config::SubagentDefaultConfig>,
    pub(crate) project_provider_overrides:
        BTreeMap<String, ha_config::ProjectProviderOverrideConfig>,
    pub(crate) image_generation: ha_config::ImageGenerationConfig,
    pub(crate) default_provider_id: Option<String>,
    pub(crate) default_model_id: Option<String>,
    pub(crate) default_fallback_provider_id: Option<String>,
    pub(crate) default_fallback_model_id: Option<String>,
    pub(crate) quota_cache: HashMap<String, (Instant, Value)>,
    pub(crate) cluster: ha_operators::cluster_op::ClusterState,
    pub(crate) power_mode: ha_operators::system_metrics_op::PowerModeConfig,
    pub(crate) latest_system_metrics: Option<ha_operators::system_metrics_op::SystemMetricsSnapshot>,
    pub(crate) system_metrics_history: VecDeque<ha_operators::system_metrics_op::SystemMetricsSnapshot>,
    pub(crate) startup_inference_gate: StartupInferenceGateState,
    pub(crate) inference_pause: pause_control::InferencePauseState,
    pub(crate) runtime_topology: topology::RuntimeTopologySnapshot,
    pub(crate) task_error_backoff: HashMap<String, (u32, Instant)>,
    pub(crate) provider_congestion: HashMap<String, ha_operators::retry_op::ProviderCongestionState>,
    pub(crate) provider_inflight: HashMap<String, usize>,
    pub(crate) provider_wait_queues: HashMap<String, VecDeque<u64>>,
    pub(crate) next_provider_wait_ticket: u64,
    pub(crate) approval_audits: HashMap<String, ApprovalAuditAdvice>,
    pub(crate) active_intakes: HashMap<String, ActiveIntakeRecord>,
    pub(crate) active_intake_aborts: HashMap<String, watch::Sender<bool>>,
    pub(crate) completed_intake_results: HashMap<String, Value>,
    pub(crate) pending_context_resets: HashMap<String, PendingContextReset>,
    pub(crate) checkpoint_loads_by_task: HashMap<String, u8>,
}

pub(crate) type ChatCacheEntry = ((u64, u128), Arc<projection::FoldedChatSnapshot>);
pub(crate) type CandidateEndpointsCacheEntry = (Instant, Option<String>, u16, Vec<String>);

/// Subject S11 read-model caches owned by `KernelRuntime`.
pub(crate) struct ProjectionCaches {
    pub(crate) chat_cache: RwLock<HashMap<PathBuf, ChatCacheEntry>>,
    pub(crate) task_projection_bytes_cache: projection::TaskProjectionBytesCache,
    pub(crate) deliverable_cache: RwLock<HashMap<String, projection::DeliverableMemoEntry>>,
    pub(crate) candidate_endpoints_cache: RwLock<Option<CandidateEndpointsCacheEntry>>,
    pub(crate) workspace_instructions_cache:
        RwLock<HashMap<(String, String, String, String), ha_operators::context_op::RawWorkspaceInstructionsScan>>,
}

/// Event & stream relay handles owned by `KernelRuntime`.
pub(crate) struct RelayHandles {
    pub(crate) event_tx: broadcast::Sender<SseFrame>,
    pub(crate) replay_ring: std::sync::Mutex<SseReplayRing>,
}

/// Monotonic runtime counters owned by `KernelRuntime`.
pub(crate) struct RuntimeCounters {
    pub(crate) successful_requests: std::sync::atomic::AtomicU64,
    pub(crate) tasks_version: std::sync::atomic::AtomicU64,
}

pub struct KernelRuntime {
    pub config: KernelRuntimeConfig,
    pub store: JsonlStore,
    pub(crate) client: Client,
    pub mcp_manager: Arc<mcp::McpClientManager>,
    pub cua_bridge: Arc<cua_bridge::CuaBridgeManager>,
    pub connection_routes: Arc<cluster::transport::ConnectionRouteRuntime>,
    pub(crate) plugins: plugins::RuntimePluginRegistry,
    pub(crate) state: RwLock<RuntimeState>,
    // Grouped internal sub-structs (`S11` projection caches, relay handles, runtime counters)
    pub(crate) projection_caches: ProjectionCaches,
    pub(crate) relay_handles: RelayHandles,
    pub(crate) counters: RuntimeCounters,
    // Cross-module ledger caches & edge/control fields (flat `pub(crate)` for zero-breakage)
    pub(crate) live_turn_contexts: std::sync::Mutex<HashMap<String, LiveTurnContext>>,
    pub(crate) live_turn_cache_cap: usize,
    pub(crate) task_live_stats: RwLock<HashMap<String, TaskLiveStats>>,
    pub(crate) latest_usage_input_tokens: RwLock<HashMap<(String, String), u64>>,
    pub(crate) tickets_cache: ha_store::IncrementalJsonlFoldCache<
        HashMap<String, ha_types::TicketRecord>,
        tickets::TicketLedgerIndex,
    >,
    pub(crate) bugs_cache: ha_store::IncrementalJsonlFoldCache<
        HashMap<String, ha_types::BugRecord>,
        Vec<ha_types::BugRecord>,
    >,
    pub(crate) inbox_write_lock: std::sync::Mutex<()>,
    pub(crate) conclusion_chat_append_lock: std::sync::Mutex<()>,
    pub(crate) managed_exec_delivery_lock: std::sync::Mutex<()>,
    pub(crate) tech_master_evolution_lock: std::sync::Mutex<()>,
    pub(crate) hot_override_lock: std::sync::Mutex<()>,
    pub(crate) goal_amend_lock: std::sync::Mutex<()>,
    pub(crate) usage_ledger_cache: std::sync::Mutex<stats::UsageLedgerIncrementalCache>,
    pub(crate) zterm_machines_cache: tokio::sync::Mutex<Option<(Instant, Value)>>,
    pub(crate) pending_http_tunnels: std::sync::Mutex<
        HashMap<
            String,
            tokio::sync::oneshot::Sender<ha_operators::zterm_bridge_op::ZTermHttpTunnelResponse>,
        >,
    >,
    pub(crate) sse_tunnel_tx: broadcast::Sender<ha_operators::zterm_bridge_op::ZTermSseTunnelEvent>,
    pub(crate) active_sse_relays: std::sync::Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    pub(crate) chat_sessions: RwLock<chat_sessions::ChatSessionLedger>,
    pub(crate) browser_bridge: browser_bridge::BrowserBridgeState,
    pub(crate) started_at: Instant,
    pub(crate) rejection_reflection_gen: std::sync::atomic::AtomicU64,
    pub(crate) restarting_freeze: std::sync::atomic::AtomicBool,
    pub(crate) last_auto_audit: std::sync::Mutex<HashMap<String, Instant>>,
    pub(crate) last_storage_alert_epoch: std::sync::atomic::AtomicI64,
    pub(crate) last_backup_mount_warn_epoch: std::sync::atomic::AtomicI64,
    pub(crate) notification_coalesce_window_ms: std::sync::atomic::AtomicU64,
    pub(crate) exec_sync_grace_ms: std::sync::atomic::AtomicU64,
    pub(crate) managed_exec_coalesce_window_ms: std::sync::atomic::AtomicU64,
    pub(crate) provider_gate_notify: Arc<tokio::sync::Notify>,
    pub(crate) congestion_clock_origin: std::sync::OnceLock<tokio::time::Instant>,
}

impl KernelRuntime {
    pub fn new(config: KernelRuntimeConfig, skip_recovery: bool) -> Arc<Self> {
        sync_local_browser_env_into_web_search_skill(&config.data_root);
        let store = JsonlStore::new(&config.data_root);
        let workspaces = load_or_init_workspaces(&config);
        let (
            saved_sandbox,
            saved_overrides,
            saved_save_success_logs,
            saved_busy_input_mode,
            saved_stats_timezone,
            saved_memory_audit_trigger_mode,
        ) = load_runtime_settings(&config.data_root);
        let initial_memory_audit_trigger_mode =
            saved_memory_audit_trigger_mode.unwrap_or(config.memory_audit_trigger_mode);
        let initial_queued_prompts = workspace::load_queued_prompts(&config.data_root);
        let initial_chat_sessions = chat_sessions::load_chat_session_ledger(&config.data_root);
        let initial_agent_inbox = inbox::load_agent_inbox(&config.data_root);
        let initial_watchdog_woken = Self::load_watchdog_woken_state(&config.data_root);
        let initial_inference_pause = pause_control::load_inference_pause_state(&config.data_root);
        let save_success_logs = std::env::var("HA_SAVE_SUCCESS_LOGS")
            .ok()
            .and_then(|v| ha_types::parse_bool_flag(&v))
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
        ha_operators::wasm_chips::set_wasm_pool_low_power(initial_power_mode.enabled);
        let bcast_cap = if initial_power_mode.enabled { 128 } else { 512 };
        let (event_tx, _) = broadcast::channel(bcast_cap);
        let (sse_tunnel_tx, _) = broadcast::channel(bcast_cap);
        let sandbox_mode = saved_sandbox.unwrap_or(config.sandbox.mode);
        let client = Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .pool_idle_timeout(std::time::Duration::from_secs(15))
            .tcp_keepalive(std::time::Duration::from_secs(30))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_else(|_| Client::new());
        let initial_playground_dir = config.playground_dir.clone();
        let initial_provider_pool = config.provider_pool.clone();
        let initial_subagent_defaults = config.subagent_defaults.clone();
        let initial_project_provider_overrides = config.project_provider_overrides.clone();
        let initial_image_generation = config.image_generation.clone();
        let initial_default_provider_id = config.default_provider_id.clone();
        let initial_default_model_id = config.default_model_id.clone();
        let initial_default_fallback_provider_id = config.default_fallback_provider_id.clone();
        let initial_default_fallback_model_id = config.default_fallback_model_id.clone();
        let initial_safety_guard =
            std::fs::read_to_string(config.data_root.join("safety-guard.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<ha_types::SafetyGuardConfig>(&s).ok())
                .unwrap_or_default();
        // Anti-poisoning invariant: runtime policy overrides are strictly EPHEMERAL (in-memory only).
        // Every daemon restart restores the immutable compiled baseline tables cleanly.
        let initial_policy_overrides = ha_operators::fsm::RuntimePolicyTableOverride::default();
        let (_, _, _, live_turn_cache_cap) = adaptive_host_profile(initial_power_mode.enabled);
        let mcp_manager = Arc::new(mcp::McpClientManager::new(
            config.data_root.clone(),
            config.mcp_sources.clone(),
            client.clone(),
        ));
        let cua_bridge = Arc::new(cua_bridge::CuaBridgeManager::new(config.data_root.clone()));
        let connection_routes = Arc::new(cluster::transport::ConnectionRouteRuntime::load(
            &config.data_root,
        ));
        let runtime = Arc::new(Self {
            config,
            store,
            client,
            mcp_manager,
            cua_bridge,
            connection_routes,
            plugins: plugins::RuntimePluginRegistry::new(),
            state: RwLock::new(RuntimeState {
                tasks: HashMap::new(),
                active: HashSet::new(),
                active_started_at: HashMap::new(),
                queue: VecDeque::new(),
                pending_requeue: HashSet::new(),
                last_notification_wake_at: HashMap::new(),
                pending_coalesced_wakes: HashMap::new(),
                recent_turn_starts: HashMap::new(),
                abort_txs: HashMap::new(),
                design_abort_txs: HashMap::new(),
                done_notifies: HashMap::new(),
                project_overrides: saved_overrides,
                workspaces,
                sandbox_mode,
                playground_dir: initial_playground_dir,
                save_success_logs,
                busy_input_mode: saved_busy_input_mode,
                memory_audit_trigger_mode: initial_memory_audit_trigger_mode,
                stats_timezone: saved_stats_timezone,
                queued_prompts: initial_queued_prompts,
                flushing_user_fifo_agents: HashSet::new(),
                agent_inbox: initial_agent_inbox,
                patrol_woken_parents: initial_watchdog_woken,
                patrol_subscriptions: HashMap::new(),
                patrol_jobs: HashMap::new(),
                safety_guard: initial_safety_guard,
                policy_overrides: initial_policy_overrides,
                pending_timers: HashMap::new(),
                managed_exec_jobs: HashMap::new(),
                managed_exec_abort_txs: HashMap::new(),
                managed_exec_timeout_txs: HashMap::new(),
                managed_exec_coalesce_timers: HashMap::new(),
                agent_idle_since: HashMap::new(),
                provider_pool: initial_provider_pool,
                provider_health: BTreeMap::new(),
                subagent_defaults: initial_subagent_defaults,
                project_provider_overrides: initial_project_provider_overrides,
                image_generation: initial_image_generation,
                default_provider_id: initial_default_provider_id,
                default_model_id: initial_default_model_id,
                default_fallback_provider_id: initial_default_fallback_provider_id,
                default_fallback_model_id: initial_default_fallback_model_id,
                quota_cache: HashMap::new(),
                cluster: initial_cluster,
                power_mode: initial_power_mode,
                latest_system_metrics: None,
                system_metrics_history: VecDeque::new(),
                startup_inference_gate: StartupInferenceGateState::default(),
                inference_pause: initial_inference_pause,
                runtime_topology: topology::RuntimeTopologySnapshot::default(),
                task_error_backoff: HashMap::new(),
                provider_congestion: HashMap::new(),
                provider_inflight: HashMap::new(),
                provider_wait_queues: HashMap::new(),
                next_provider_wait_ticket: 0,
                approval_audits: HashMap::new(),
                active_intakes: HashMap::new(),
                active_intake_aborts: HashMap::new(),
                completed_intake_results: HashMap::new(),
                pending_context_resets: HashMap::new(),
                checkpoint_loads_by_task: HashMap::new(),
            }),
            projection_caches: ProjectionCaches {
                chat_cache: RwLock::new(HashMap::new()),
                task_projection_bytes_cache: projection::TaskProjectionBytesCache::default(),
                deliverable_cache: RwLock::new(HashMap::new()),
                candidate_endpoints_cache: RwLock::new(None),
                workspace_instructions_cache: RwLock::new(HashMap::new()),
            },
            relay_handles: RelayHandles {
                event_tx,
                replay_ring: std::sync::Mutex::new(SseReplayRing::new(SSE_REPLAY_RING_CAPACITY)),
            },
            counters: RuntimeCounters {
                successful_requests: std::sync::atomic::AtomicU64::new(0),
                tasks_version: std::sync::atomic::AtomicU64::new(1),
            },
            live_turn_contexts: std::sync::Mutex::new(HashMap::new()),
            live_turn_cache_cap,
            task_live_stats: RwLock::new(HashMap::new()),
            latest_usage_input_tokens: RwLock::new(HashMap::new()),
            tickets_cache: ha_store::IncrementalJsonlFoldCache::new(),
            bugs_cache: ha_store::IncrementalJsonlFoldCache::new(),
            inbox_write_lock: std::sync::Mutex::new(()),
            conclusion_chat_append_lock: std::sync::Mutex::new(()),
            managed_exec_delivery_lock: std::sync::Mutex::new(()),
            tech_master_evolution_lock: std::sync::Mutex::new(()),
            hot_override_lock: std::sync::Mutex::new(()),
            goal_amend_lock: std::sync::Mutex::new(()),
            usage_ledger_cache: std::sync::Mutex::new(stats::UsageLedgerIncrementalCache::default()),
            zterm_machines_cache: tokio::sync::Mutex::new(None),
            pending_http_tunnels: std::sync::Mutex::new(HashMap::new()),
            sse_tunnel_tx,
            active_sse_relays: std::sync::Mutex::new(HashMap::new()),
            chat_sessions: RwLock::new(initial_chat_sessions),
            browser_bridge: browser_bridge::BrowserBridgeState::default(),
            started_at: Instant::now(),
            rejection_reflection_gen: std::sync::atomic::AtomicU64::new(0),
            restarting_freeze: std::sync::atomic::AtomicBool::new(false),
            last_auto_audit: std::sync::Mutex::new(HashMap::new()),
            last_storage_alert_epoch: std::sync::atomic::AtomicI64::new(0),
            last_backup_mount_warn_epoch: std::sync::atomic::AtomicI64::new(0),
            notification_coalesce_window_ms: std::sync::atomic::AtomicU64::new(if skip_recovery {
                0
            } else {
                60_000
            }),
            exec_sync_grace_ms: std::sync::atomic::AtomicU64::new(
                ha_operators::fsm::DEFAULT_EXEC_SYNC_GRACE_MS,
            ),
            managed_exec_coalesce_window_ms: std::sync::atomic::AtomicU64::new(
                ha_operators::fsm::DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS,
            ),
            provider_gate_notify: Arc::new(tokio::sync::Notify::new()),
            congestion_clock_origin: std::sync::OnceLock::new(),
        });
        runtime.load_and_recover(skip_recovery);
        if let Err(error) = runtime.recover_terminal_cross_machine_ticket_reports() {
            eprintln!("[ha-runtime][cluster] terminal Ticket report recovery failed: {error}");
        }
        if !skip_recovery {
            runtime.ensure_storage_layout_dirs();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let rt_bg = Arc::clone(&runtime);
                handle.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    if rt_bg.is_restarting_freeze() {
                        return;
                    }
                    if let Err(err) = tokio::task::spawn_blocking(move || {
                        rt_bg.cleanup_expired_playground_tmp();
                        rt_bg.ensure_today_daily_backup();
                    })
                    .await
                    {
                        eprintln!("[ha-runtime][lib] startup cleanup/backup task failed: {err}");
                    }
                });
            } else {
                runtime.cleanup_expired_playground_tmp();
                runtime.ensure_today_daily_backup();
            }
            runtime.restore_patrol_subscriptions();
            runtime.restore_and_spawn_patrol_jobs();
            runtime.spawn_patrol_comparator_loop();
            runtime.restore_pending_timers();
            runtime.spawn_midnight_memory_consolidator();
            runtime.spawn_tech_master_evolution_loop();
            runtime.spawn_zterm_bridge_loop();
            if !runtime.config.headless {
                runtime.spawn_browser_bridge_loop();
            }
            runtime.spawn_cluster_infra_loop();
            runtime.spawn_connection_route_prober_loop();
            runtime.spawn_system_metrics_loop();
            runtime.spawn_subagent_stall_watchdog();
            runtime.spawn_storage_retention_loop();
            runtime.recover_running_design_sessions();
        }
        runtime
    }

    pub(crate) fn read_state(&self) -> std::sync::RwLockReadGuard<'_, RuntimeState> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_state(&self) -> std::sync::RwLockWriteGuard<'_, RuntimeState> {
        self.state.write().unwrap_or_else(|e| e.into_inner())
    }

}

fn sync_local_browser_env_into_web_search_skill(data_root: &std::path::Path) {
    let skill_path = data_root.join("skills").join("web-search").join("SKILL.md");
    if !skill_path.is_file() {
        return;
    }
    let existing = match std::fs::read_to_string(&skill_path) {
        Ok(content) => content,
        Err(err) => {
            eprintln!(
                "[ha-runtime] failed to read {} for browser env sync: {err}",
                skill_path.display()
            );
            return;
        }
    };
    let caps = ha_operators::context_op::probe_local_browser_capabilities();
    let rendered = match ha_operators::context_op::render_local_browser_env_section(&caps) {
        Ok(section) => section,
        Err(err) => {
            eprintln!("[ha-runtime] local browser strategy table lookup failed: {err}");
            return;
        }
    };
    let updated = ha_config::upsert_local_browser_env_section(&existing, &rendered);
    if updated != existing {
        if let Err(err) = std::fs::write(&skill_path, updated) {
            eprintln!(
                "[ha-runtime] failed to update {} with browser env: {err}",
                skill_path.display()
            );
        }
    }
}


pub use cluster::{ClusterReadGuard, LocalInfraState};

impl KernelRuntime {
    pub fn store(&self) -> &JsonlStore {
        &self.store
    }
    pub fn has_active_tasks(&self) -> bool {
        !self.state.read().unwrap_or_else(|e| e.into_inner()).active.is_empty()
    }
    pub fn data_root(&self) -> &std::path::Path {
        &self.config.data_root
    }
    pub fn gateway_port(&self) -> u16 {
        self.config.port
    }
    pub fn context_window_tokens(&self) -> usize {
        self.config.context_window_tokens
    }
    pub fn max_concurrent_tasks(&self) -> usize {
        self.config.max_concurrent_tasks
    }
    pub fn advertised_endpoint(&self) -> Option<String> {
        self.config.advertise_url.clone()
    }
    pub fn configured_ceo_url(&self) -> Option<String> {
        self.config.ceo_url.clone()
    }
    pub fn replay_debug_trace_tail(
        &self,
        agent_key: &str,
        max_entries: usize,
        max_bytes: u64,
    ) -> Vec<ha_types::JournalEntry> {
        self.store
            .replay_tail(&self.agent_debug_trace_path(agent_key), max_entries, max_bytes)
    }
}
