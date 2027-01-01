//! Owns the runtime state and orchestration of HumanAgent tasks and execution turns.
//! `KernelRuntime` composes lifecycle, dispatch, turn, recovery, and edge modules.
//! Domain contracts, pure operators, and journal storage remain in their own crates;
//! edge adapters reach orchestration through `KernelRuntime`.
pub mod plugins;
pub mod plugin_host;
pub mod upgrade_inbox;
use std::path::PathBuf;
mod boot_graph;
mod boot_recovery;
mod runtime_fault;
pub mod bugs;
pub mod learned_permissions;
mod checkpoint_mgmt;
pub mod chat_sessions;
pub mod compactor;
pub mod cluster;
pub mod codex_oauth;
mod escalation;
mod image_gen;
mod design;
mod intake;
mod session_task_tags;
pub mod inbox;
pub mod hot_override;
pub mod mcp;
pub mod mobile_device;
pub mod pause_control;
pub mod platform;
pub mod proot_sandbox;
pub mod topology;
mod dispatch;
mod memory;
pub mod patrol_jobs;
pub mod patrol_pool;
mod policy_overrides;
pub mod provider_health;
pub mod stats;
pub mod storage;
pub(crate) mod sticky_turn_store;
pub mod system_metrics;
pub mod task_archive;
pub mod tech_master_evolution;
pub mod ui_state;
mod browser_bridge;
pub mod cua_bridge;
pub mod tickets;
mod turn_loop;
mod workspace;
mod zterm_bridge;
mod zterm_relay_host;
mod review_gate;
mod runtime_helpers;
pub mod task_lifecycle;
pub mod three_tier_backfill;
pub mod provider_router;
mod swarm_board;
mod patrol_timer_runtime;
mod managed_exec;
mod projection;

pub use boot_recovery::{should_sweep_stale_live_turn_context_on_boot, StartupInferenceGateState};
pub use pause_control::write_planned_restart_marker;
pub use intake::{
    ActiveIntakeGuard, ChatReceiveRequest, PrepareChatIntakeRequest, PreparedChatIntake,
    PreparedIntakeAction,
};
pub use turn_loop::tool_exec::{
    execute_with_external_side_effect_idempotency, match_high_risk_idempotent_external_tool,
    HighRiskIdempotentToolRule,
};
pub use turn_loop::tool_fold::{
    fold_old_tool_outputs_aligned_with_tunables, ToolFoldCacheAnchorState, ToolOutputFoldReport,
};
pub use escalation::ApprovalInboxQueryHandle;
pub use runtime_helpers::{
    adaptive_host_profile, adaptive_host_profile_for_tier, detect_host_memory_mb,
};
pub use tickets::{apply_ticket_journal_entry, fold_ticket_journal, TicketProjection};
pub use swarm_board::ScopedBoardQuery;
pub use turn_loop::AgentDebugContextProjection;
pub use patrol_timer_runtime::{PatrolSubscription, PatrolTickOutcome, TimerScheduleRecord};
pub use projection::{
    compact_snapshot_for_list_preserving_active_plan, AgentNode, CallChainStallDiagnosis,
    ProjectCenterOptions, ProjectNode, ProjectedTask, TaskLiveStats, WorkspaceNode,
    WorkspaceRegistry, DEFAULT_STALL_SUSPECT_SECS,
};
pub use task_lifecycle::CreateTrustLevel;
pub use workspace::{EnqueuePromptRequest, ProjectAutomationPatch};

use crate::workspace::{load_or_init_workspaces, load_runtime_settings_doc, write_file_atomic};
use ha_config::KernelRuntimeConfig;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::{
    task_create_op, task_handoff_op, TaskCreateInput,
};
use ha_store::JsonlStore;
use ha_types::{
    AgentRuntimeStatus, ConsoleAgentRole, ImageAttachment, KernelError, ProjectConcurrencyConfig,
    SandboxMode, SseFrame, SseReplayRing, TaskSnapshot, TaskStage, TaskStatus,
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

#[doc(hidden)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTurnContext {
    #[serde(default)]
    pub(crate) inbox: Option<inbox::InboxNotices>,
    pub holder: String,
    pub role: ConsoleAgentRole,
    #[serde(default)]
    pub interactive_mode: Option<ha_types::InteractiveMode>,
    pub workspace_cwd: Option<String>,
    pub checkpoint_count: usize,
    pub seen_journal_len: usize,
    #[serde(default)]
    pub seen_goal_patch_seq: u64,
    #[serde(default)]
    pub folded_goal_patch_seq: u64,
    pub messages: Vec<ha_types::ModelMessage>,
}

impl LiveTurnContext {
    #[doc(hidden)]
    pub fn sample_for_test(
        holder: &str,
        checkpoint_count: usize,
        messages: Vec<ha_types::ModelMessage>,
    ) -> Self {
        Self {
            inbox: None,
            holder: holder.to_string(),
            role: ConsoleAgentRole::Explicit,
            interactive_mode: None,
            workspace_cwd: None,
            checkpoint_count,
            seen_journal_len: 1,
            seen_goal_patch_seq: 0,
            folded_goal_patch_seq: 0,
            messages,
        }
    }
}

impl KernelRuntime {
    #[doc(hidden)]
    pub fn set_latest_task_usage_input_tokens_for_test(
        &self,
        task_id: &str,
        agent_key: &str,
        tokens: u64,
    ) {
        self.latest_usage_input_tokens
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert((task_id.to_string(), agent_key.to_string()), Some(tokens));
    }

    #[doc(hidden)]
    pub fn insert_task_snapshot_for_test(&self, snap: TaskSnapshot) {
        self.write_scheduler()
            .tasks
            .insert(snap.task_id.clone(), Arc::new(snap));
    }
}

#[derive(Debug, Clone)]
pub struct PendingContextReset {
    pub reason: &'static str,
    pub target_checkpoint_id: String,
    pub reminder_message: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingAtomicCheckpointSave {
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub title_hint: Option<String>,
    #[serde(default)]
    pub goal_id: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub next_goal_hint: Option<String>,
    #[serde(default)]
    pub hint_facts: Vec<String>,
    #[serde(default)]
    pub hint_artifacts: Vec<String>,
    #[serde(default)]
    pub defer_on_steering: bool,
    #[serde(default)]
    pub from_goal_update: bool,
}

/// L1 Bounded Context: Runtime configuration, policy overrides, power/system metrics,
/// cluster lease state, and topology snapshot.
///
/// Lock ordering: L1 -> L2 -> L3 -> L4 -> L5 -> L6 -> L7.
pub(crate) struct RuntimeConfigState {
    pub(crate) project_overrides: HashMap<String, ProjectConcurrencyConfig>,
    pub(crate) sandbox_mode: SandboxMode,
    pub(crate) playground_dir: PathBuf,
    pub(crate) save_success_logs: bool,
    pub(crate) busy_input_mode: ha_types::BusyInputMode,
    pub(crate) memory_audit_trigger_mode: ha_types::MemoryAuditTriggerMode,
    pub(crate) stats_timezone: String,
    pub(crate) self_source_repo_path: Option<String>,
    pub(crate) rsi_auto_evolve_enabled: bool,
    pub(crate) model_context_windows: BTreeMap<String, usize>,
    pub(crate) bedrock_tunables: ha_types::BedrockTunables,
    pub(crate) safety_guard: ha_types::SafetyGuardConfig,
    pub(crate) policy_overrides: ha_operators::fsm::RuntimePolicyTableOverride,
    pub(crate) power_mode: ha_operators::system_metrics_op::PowerModeConfig,
    pub(crate) latest_system_metrics: Option<ha_operators::system_metrics_op::SystemMetricsSnapshot>,
    pub(crate) system_metrics_history:
        VecDeque<ha_operators::system_metrics_op::SystemMetricsSnapshot>,
    pub(crate) cluster: ha_operators::cluster_op::ClusterState,
    pub(crate) runtime_topology: topology::RuntimeTopologySnapshot,
}

/// L2 Bounded Context: Registered workspaces and project metadata.
///
/// Lock ordering: L1 -> L2 -> L3 -> L4 -> L5 -> L6 -> L7.
pub(crate) struct WorkspaceRegistryState {
    pub(crate) workspaces: WorkspaceRegistry,
}

/// L3 Bounded Context: Task lifecycle snapshots, active/queued scheduling,
/// abort/notification handles, pause/startup gates, intakes, and context resets.
///
/// Lock ordering: L1 -> L2 -> L3 -> L4 -> L5 -> L6 -> L7.
pub(crate) struct TaskSchedulerState {
    pub(crate) tasks: HashMap<String, Arc<TaskSnapshot>>,
    pub(crate) active: HashSet<String>,
    pub(crate) active_started_at: HashMap<String, chrono::DateTime<chrono::Utc>>,
    pub(crate) queue: VecDeque<String>,
    pub(crate) pending_requeue: HashSet<String>,
    pub(crate) abort_txs: HashMap<String, watch::Sender<bool>>,
    pub(crate) design_abort_txs: HashMap<String, watch::Sender<bool>>,
    pub(crate) done_notifies: HashMap<String, Arc<Notify>>,
    pub(crate) agent_idle_since: HashMap<String, tokio::time::Instant>,
    pub(crate) startup_inference_gate: StartupInferenceGateState,
    pub(crate) inference_pause: pause_control::InferencePauseState,
    pub(crate) task_error_backoff: HashMap<String, (u32, Instant)>,
    pub(crate) backoff_wake_scheduled: HashSet<String>,
    pub(crate) approval_audits: HashMap<String, ApprovalAuditAdvice>,
    pub(crate) active_intakes: HashMap<String, ActiveIntakeRecord>,
    pub(crate) active_intake_aborts: HashMap<String, watch::Sender<bool>>,
    pub(crate) completed_intake_results: HashMap<String, Value>,
    pub(crate) pending_context_resets: HashMap<String, PendingContextReset>,
    pub(crate) pending_atomic_checkpoint_saves: HashMap<String, Arc<PendingAtomicCheckpointSave>>,
    pub(crate) pending_compaction_notifies: HashMap<String, Arc<Notify>>,
    pub(crate) checkpoint_loads_by_task: HashMap<String, u8>,
}

/// L4 Bounded Context: Durable agent mailbox, queued user prompts, FIFO flush state,
/// and coalesced wake scheduling.
///
/// Lock ordering: L1 -> L2 -> L3 -> L4 -> L5 -> L6 -> L7.
pub(crate) struct MailboxHubState {
    pub(crate) agent_inbox: Vec<ha_types::AgentInboxItem>,
    pub(crate) queued_prompts: Vec<ha_types::QueuedPromptItem>,
    pub(crate) flushing_user_fifo_agents: HashSet<String>,
    pub(crate) last_notification_wake_at: HashMap<String, Instant>,
    pub(crate) pending_coalesced_wakes: HashMap<String, tokio::task::AbortHandle>,
    pub(crate) pending_wave_wake_parents: HashSet<String>,
}

/// L5 Bounded Context: Managed background command jobs, abort/timeout channels,
/// coalesce timers, and pending timer schedules.
///
/// Lock ordering: L1 -> L2 -> L3 -> L4 -> L5 -> L6 -> L7.
pub(crate) struct ManagedExecPoolState {
    pub(crate) managed_exec_jobs: HashMap<String, ha_types::ManagedExecJobRecord>,
    pub(crate) managed_exec_abort_txs: HashMap<String, watch::Sender<bool>>,
    pub(crate) managed_exec_timeout_txs: HashMap<String, watch::Sender<u64>>,
    pub(crate) managed_exec_coalesce_timers: HashMap<String, tokio::task::AbortHandle>,
    pub(crate) pending_timers: HashMap<String, TimerScheduleRecord>,
}

/// L6 Bounded Context: Provider pool, health/congestion tracking, routing defaults,
/// image generation config, quota cache, and provider admission wait queues.
///
/// Lock ordering: L1 -> L2 -> L3 -> L4 -> L5 -> L6 -> L7.
pub(crate) struct ProviderRouterState {
    pub(crate) provider_pool: BTreeMap<String, ha_config::ProviderPoolEntry>,
    pub(crate) provider_max_inflight: BTreeMap<String, usize>,
    pub(crate) prefix_warmup_last_warmed_ms: HashMap<String, u64>,
    pub(crate) prefix_warmup_active_leader: HashMap<String, String>,
    pub(crate) provider_health:
        BTreeMap<String, ha_operators::provider_health_op::ProviderHealthState>,
    pub(crate) subagent_defaults: BTreeMap<String, ha_config::SubagentDefaultConfig>,
    pub(crate) project_provider_overrides:
        BTreeMap<String, ha_config::ProjectProviderOverrideConfig>,
    pub(crate) image_generation: ha_config::ImageGenerationConfig,
    pub(crate) default_provider_id: Option<String>,
    pub(crate) default_model_id: Option<String>,
    pub(crate) default_fallback_provider_id: Option<String>,
    pub(crate) default_fallback_model_id: Option<String>,
    pub(crate) quota_cache: HashMap<String, (Instant, Value)>,
    pub(crate) provider_congestion:
        HashMap<String, ha_operators::retry_op::ProviderCongestionState>,
    pub(crate) provider_inflight: HashMap<String, usize>,
    pub(crate) provider_wait_queues: HashMap<String, VecDeque<u64>>,
    pub(crate) next_provider_wait_ticket: u64,
}

/// L7 Bounded Context: Patrol subscriptions, scheduled patrol jobs, and woken parent tracking.
///
/// Lock ordering: L1 -> L2 -> L3 -> L4 -> L5 -> L6 -> L7.
pub(crate) struct PatrolRuntimeState {
    pub(crate) patrol_woken_parents: HashMap<String, String>,
    pub(crate) patrol_subscriptions: HashMap<String, PatrolSubscription>,
    pub(crate) patrol_jobs: HashMap<String, ha_types::PatrolJob>,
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
    pub(crate) provider_routing_epoch: std::sync::atomic::AtomicU64,
}

/// Composition root for HumanAgent runtime orchestration.
///
/// # Lock Ordering Invariant
///
/// Runtime mutable state is partitioned into 7 independent Bounded Context locks:
///
/// `L1 config_state -> L2 workspaces_state -> L3 scheduler_state -> L4 mailbox_state -> L5 exec_pool_state -> L6 provider_state -> L7 patrol_state`
///
/// Rules:
/// 1. Never acquire a lower-numbered lock while holding a higher-numbered lock.
/// 2. Prefer short, non-overlapping lock scopes: read/clone the required snapshot and drop
///    the guard before acquiring another domain lock whenever cross-domain atomicity is not
///    strictly required.
/// 3. Never hold any `std::sync::RwLock` guard across an `.await` point.
pub struct KernelRuntime {
    pub config: KernelRuntimeConfig,
    pub store: JsonlStore,
    pub(crate) client: Client,
    pub mcp_manager: Arc<mcp::McpClientManager>,
    pub mcp_events: Arc<mcp::events::McpEventManager>,
    pub cua_bridge: Arc<cua_bridge::CuaBridgeManager>,
    pub connection_routes: Arc<cluster::transport::ConnectionRouteRuntime>,
    pub plugin_host: Arc<plugin_host::PluginHost>,
    pub upgrade_inbox: Arc<upgrade_inbox::UpgradeInboxStore>,
    pub(crate) bedrock_tunables_handle: Arc<RwLock<ha_types::BedrockTunables>>,
    pub(crate) plugins: plugins::RuntimePluginRegistry,
    pub(crate) config_state: RwLock<RuntimeConfigState>,
    pub(crate) workspaces_state: RwLock<WorkspaceRegistryState>,
    pub(crate) scheduler_state: RwLock<TaskSchedulerState>,
    pub(crate) mailbox_state: RwLock<MailboxHubState>,
    pub(crate) exec_pool_state: RwLock<ManagedExecPoolState>,
    pub(crate) provider_state: RwLock<ProviderRouterState>,
    pub(crate) patrol_state: RwLock<PatrolRuntimeState>,
    // Grouped internal sub-structs (`S11` projection caches, relay handles, runtime counters)
    pub(crate) projection_caches: ProjectionCaches,
    pub(crate) relay_handles: RelayHandles,
    pub(crate) counters: RuntimeCounters,
    pub(crate) boot_id: String,
    // Cross-module ledger caches & edge/control fields (flat `pub(crate)` for zero-breakage)
    pub(crate) live_turn_contexts: std::sync::Mutex<HashMap<String, LiveTurnContext>>,
    pub(crate) live_turn_cache_cap: usize,
    pub(crate) cache_slot_pool:
        std::sync::Mutex<sticky_turn_store::CacheSlotPoolStore>,
    pub(crate) sticky_turn_states:
        std::sync::Mutex<sticky_turn_store::StickyTurnStateStore>,
    pub(crate) cluster_relay_backoff:
        std::sync::Mutex<std::collections::BTreeMap<String, (u64, u32)>>,
    pub(crate) error_storm_tracker:
        std::sync::Mutex<ha_operators::fsm::ErrorStormTracker>,
    pub(crate) logged_checkpoint_mismatches:
        std::sync::Mutex<std::collections::BTreeSet<(String, String)>>,
    pub(crate) task_live_stats: RwLock<HashMap<String, TaskLiveStats>>,
    pub(crate) latest_usage_input_tokens: RwLock<HashMap<(String, String), Option<u64>>>,
    pub(crate) latest_usage_reset_ms: RwLock<HashMap<String, i64>>,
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
    pub(crate) zterm_relay_host_connected: std::sync::atomic::AtomicBool,
    pub(crate) chat_sessions: chat_sessions::ChatSessionStore,
    pub(crate) ui_state: RwLock<ui_state::PersistedUiState>,
    pub(crate) browser_bridge: browser_bridge::BrowserBridgeState,
    pub(crate) started_at: Instant,
    pub(crate) rejection_reflection_gen: std::sync::atomic::AtomicU64,
    pub(crate) restarting_freeze: std::sync::atomic::AtomicBool,
    pub(crate) last_auto_audit: std::sync::Mutex<HashMap<String, Instant>>,
    pub(crate) last_storage_alert_epoch: std::sync::atomic::AtomicI64,
    pub(crate) last_backup_mount_warn_epoch: std::sync::atomic::AtomicI64,
    pub(crate) exec_sync_grace_ms: std::sync::atomic::AtomicU64,
    pub(crate) managed_exec_coalesce_window_ms: std::sync::atomic::AtomicU64,
    pub(crate) skip_recovery: bool,
    pub(crate) boot_recovery_ready: std::sync::atomic::AtomicBool,
    pub(crate) boot_ready_notify: tokio::sync::Notify,
    pub(crate) patrol_jobs_started: std::sync::atomic::AtomicBool,
    pub(crate) provider_gate_notify: Arc<tokio::sync::Notify>,
    pub(crate) provider_recovery_notify: Arc<tokio::sync::Notify>,
    pub(crate) last_healthy_recovery_notify_ms: std::sync::atomic::AtomicU64,
    pub(crate) prefix_warmup_notify: Arc<tokio::sync::Notify>,
    pub(crate) congestion_clock_origin: std::sync::OnceLock<tokio::time::Instant>,
    pub(crate) inference_rt_handle: std::sync::OnceLock<tokio::runtime::Handle>,
    pub(crate) self_weak: std::sync::OnceLock<std::sync::Weak<KernelRuntime>>,
}

impl KernelRuntime {
    fn build_unrecovered(
        config: KernelRuntimeConfig,
        skip_recovery: bool,
        boot_recovery_ready: bool,
    ) -> (Arc<Self>, ha_operators::system_metrics_op::PowerTierProfile) {
        sync_local_browser_env_into_web_search_skill(&config.data_root);
        if cfg!(target_os = "android")
            || std::env::var("HA_ANDROID_LOCAL_EDITION").as_deref() == Ok("1")
        {
            if let Err(err) = crate::proot_sandbox::ensure_android_local_agents_md(&config.data_root)
            {
                eprintln!("[ha-runtime][android] seed AGENTS.md failed: {err}");
            }
            let _pruned = crate::proot_sandbox::prune_android_temp_dirs(
                &config.data_root,
                ha_operators::android_storage_policy_op::ANDROID_TMP_MAX_AGE_SECS,
                ha_operators::android_storage_policy_op::ANDROID_TMP_MAX_BYTES,
            );
        }
        let settings_doc = load_runtime_settings_doc(&config.data_root);
        let saved_sandbox = settings_doc.sandbox_mode;
        let saved_overrides = settings_doc.project_overrides;
        let saved_save_success_logs = settings_doc.save_success_logs;
        let saved_busy_input_mode = settings_doc.busy_input_mode;
        let saved_stats_timezone = settings_doc.stats_timezone;
        let saved_memory_audit_trigger_mode = settings_doc.memory_audit_trigger_mode;
        let saved_self_source_repo_path = settings_doc.self_source_repo_path;
        let initial_rsi_auto_evolve_enabled = settings_doc.rsi_auto_evolve_enabled;
        let initial_model_context_windows = settings_doc.model_context_windows.clone();
        let initial_bedrock_tunables =
            ha_operators::bedrock_tunables_op::clamp_bedrock_tunables(settings_doc.bedrock_tunables);
        let store = JsonlStore::with_capacities(
            &config.data_root,
            initial_bedrock_tunables.storage_and_boot.seq_cache_capacity,
            initial_bedrock_tunables.storage_and_boot.seq_cache_capacity,
            initial_bedrock_tunables.storage_and_boot.snapshot_cache_capacity,
        );
        let workspaces = load_or_init_workspaces(&config, saved_self_source_repo_path.as_deref());
        let initial_memory_audit_trigger_mode =
            saved_memory_audit_trigger_mode.unwrap_or(config.memory_audit_trigger_mode);
        let initial_queued_prompts = workspace::load_queued_prompts(&config.data_root);
        let initial_chat_sessions = chat_sessions::ChatSessionStore::load(&config.data_root);
        let initial_ui_state = ui_state::load_ui_state(&config.data_root);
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
            system_metrics::InitialPowerModeOverrides {
                default_enabled: config.low_power,
                ultra_low_power: config.ultra_low_power,
                max_concurrency: config.low_power_max_concurrency,
                memory_soft_limit_mb: config.low_power_memory_soft_limit_mb,
                cpu_soft_limit_pct: config.low_power_cpu_soft_limit_pct,
                gpu_soft_limit_pct: config.low_power_gpu_soft_limit_pct,
                cli_force_low_power: config.cli_low_power_override,
                cli_force_ultra_low_power: config.cli_ultra_low_power_override,
            },
        );
        let initial_tier = initial_power_mode.effective_tier();
        let tier_profile = ha_operators::system_metrics_op::resolve_power_tier_profile(initial_tier);
        let save_success_logs = if tier_profile.allow_success_log_spills {
            save_success_logs
        } else {
            false
        };
        let bcast_cap = tier_profile.broadcast_channel_cap;
        let replay_cap = tier_profile.sse_replay_ring_capacity;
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
        let initial_provider_max_inflight = config.provider_max_inflight.clone();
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
        let (_, _, _, live_turn_cache_cap) = adaptive_host_profile_for_tier(initial_tier);
        let mcp_manager = Arc::new(mcp::McpClientManager::new(
            config.data_root.clone(),
            config.mcp_sources.clone(),
            client.clone(),
        ));
        let mcp_events = Arc::new(mcp::events::McpEventManager::new(config.data_root.clone()));
        let cua_bridge = Arc::new(cua_bridge::CuaBridgeManager::new(config.data_root.clone()));
        let connection_routes = Arc::new(cluster::transport::ConnectionRouteRuntime::load(
            &config.data_root,
        ));
        let sticky_turn_states = std::sync::Mutex::new(
            sticky_turn_store::StickyTurnStateStore::load(
                &config.data_root,
                chrono::Utc::now().timestamp_millis().max(0) as u64,
            ),
        );
        let cache_slot_pool = std::sync::Mutex::new(
            sticky_turn_store::CacheSlotPoolStore::load(
                &config.data_root,
                chrono::Utc::now().timestamp_millis().max(0) as u64,
            ),
        );
        let bedrock_tunables_handle = Arc::new(RwLock::new(initial_bedrock_tunables.clone()));
        let mut plugin_host_inner = plugin_host::PluginHost::new(&config.data_root);
        plugin_host_inner.attach_tunables_handle(Arc::clone(&bedrock_tunables_handle));
        let plugin_host = Arc::new(plugin_host_inner);
        let upgrade_inbox = Arc::new(upgrade_inbox::UpgradeInboxStore::new(&config.data_root));
        let runtime = Arc::new(Self {
            config,
            store,
            client,
            mcp_manager,
            mcp_events,
            cua_bridge,
            connection_routes,
            plugin_host,
            upgrade_inbox,
            bedrock_tunables_handle,
            plugins: plugins::RuntimePluginRegistry::new(),
            config_state: RwLock::new(RuntimeConfigState {
                project_overrides: saved_overrides,
                sandbox_mode,
                playground_dir: initial_playground_dir,
                save_success_logs,
                busy_input_mode: saved_busy_input_mode,
                memory_audit_trigger_mode: initial_memory_audit_trigger_mode,
                stats_timezone: saved_stats_timezone,
                self_source_repo_path: saved_self_source_repo_path,
                rsi_auto_evolve_enabled: initial_rsi_auto_evolve_enabled,
                model_context_windows: initial_model_context_windows,
                bedrock_tunables: initial_bedrock_tunables,
                safety_guard: initial_safety_guard,
                policy_overrides: initial_policy_overrides,
                power_mode: initial_power_mode,
                latest_system_metrics: None,
                system_metrics_history: VecDeque::new(),
                cluster: initial_cluster,
                runtime_topology: topology::RuntimeTopologySnapshot::default(),
            }),
            workspaces_state: RwLock::new(WorkspaceRegistryState { workspaces }),
            scheduler_state: RwLock::new(TaskSchedulerState {
                tasks: HashMap::new(),
                active: HashSet::new(),
                active_started_at: HashMap::new(),
                queue: VecDeque::new(),
                pending_requeue: HashSet::new(),
                abort_txs: HashMap::new(),
                design_abort_txs: HashMap::new(),
                done_notifies: HashMap::new(),
                agent_idle_since: HashMap::new(),
                startup_inference_gate: StartupInferenceGateState::default(),
                inference_pause: initial_inference_pause,
                task_error_backoff: HashMap::new(),
                backoff_wake_scheduled: HashSet::new(),
                approval_audits: HashMap::new(),
                active_intakes: HashMap::new(),
                active_intake_aborts: HashMap::new(),
                completed_intake_results: HashMap::new(),
                pending_context_resets: HashMap::new(),
                pending_atomic_checkpoint_saves: HashMap::new(),
                pending_compaction_notifies: HashMap::new(),
                checkpoint_loads_by_task: HashMap::new(),
            }),
            mailbox_state: RwLock::new(MailboxHubState {
                agent_inbox: initial_agent_inbox,
                queued_prompts: initial_queued_prompts,
                flushing_user_fifo_agents: HashSet::new(),
                last_notification_wake_at: HashMap::new(),
                pending_coalesced_wakes: HashMap::new(),
                pending_wave_wake_parents: HashSet::new(),
            }),
            exec_pool_state: RwLock::new(ManagedExecPoolState {
                managed_exec_jobs: HashMap::new(),
                managed_exec_abort_txs: HashMap::new(),
                managed_exec_timeout_txs: HashMap::new(),
                managed_exec_coalesce_timers: HashMap::new(),
                pending_timers: HashMap::new(),
            }),
            provider_state: RwLock::new(ProviderRouterState {
                provider_pool: initial_provider_pool,
                provider_max_inflight: initial_provider_max_inflight,
                prefix_warmup_last_warmed_ms: HashMap::new(),
                prefix_warmup_active_leader: HashMap::new(),
                provider_health: BTreeMap::new(),
                subagent_defaults: initial_subagent_defaults,
                project_provider_overrides: initial_project_provider_overrides,
                image_generation: initial_image_generation,
                default_provider_id: initial_default_provider_id,
                default_model_id: initial_default_model_id,
                default_fallback_provider_id: initial_default_fallback_provider_id,
                default_fallback_model_id: initial_default_fallback_model_id,
                quota_cache: HashMap::new(),
                provider_congestion: HashMap::new(),
                provider_inflight: HashMap::new(),
                provider_wait_queues: HashMap::new(),
                next_provider_wait_ticket: 0,
            }),
            patrol_state: RwLock::new(PatrolRuntimeState {
                patrol_woken_parents: initial_watchdog_woken,
                patrol_subscriptions: HashMap::new(),
                patrol_jobs: HashMap::new(),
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
                replay_ring: std::sync::Mutex::new(SseReplayRing::new(replay_cap)),
            },
            counters: RuntimeCounters {
                successful_requests: std::sync::atomic::AtomicU64::new(0),
                tasks_version: std::sync::atomic::AtomicU64::new(1),
                provider_routing_epoch: std::sync::atomic::AtomicU64::new(1),
            },
            boot_id: format!("boot-{}", uuid::Uuid::new_v4().simple()),
            live_turn_contexts: std::sync::Mutex::new(HashMap::new()),
            live_turn_cache_cap,
            cache_slot_pool,
            sticky_turn_states,
            cluster_relay_backoff: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            error_storm_tracker: std::sync::Mutex::new(
                ha_operators::fsm::ErrorStormTracker::default(),
            ),
            logged_checkpoint_mismatches: std::sync::Mutex::new(std::collections::BTreeSet::new()),
            task_live_stats: RwLock::new(HashMap::new()),
            latest_usage_input_tokens: RwLock::new(HashMap::new()),
            latest_usage_reset_ms: RwLock::new(HashMap::new()),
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
            zterm_relay_host_connected: std::sync::atomic::AtomicBool::new(false),
            chat_sessions: initial_chat_sessions,
            ui_state: RwLock::new(initial_ui_state),
            browser_bridge: browser_bridge::BrowserBridgeState::default(),
            started_at: Instant::now(),
            rejection_reflection_gen: std::sync::atomic::AtomicU64::new(0),
            restarting_freeze: std::sync::atomic::AtomicBool::new(false),
            last_auto_audit: std::sync::Mutex::new(HashMap::new()),
            last_storage_alert_epoch: std::sync::atomic::AtomicI64::new(0),
            last_backup_mount_warn_epoch: std::sync::atomic::AtomicI64::new(0),
            exec_sync_grace_ms: std::sync::atomic::AtomicU64::new(
                ha_operators::fsm::DEFAULT_EXEC_SYNC_GRACE_MS,
            ),
            managed_exec_coalesce_window_ms: std::sync::atomic::AtomicU64::new(
                ha_operators::fsm::DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS,
            ),
            skip_recovery,
            boot_recovery_ready: std::sync::atomic::AtomicBool::new(boot_recovery_ready),
            boot_ready_notify: tokio::sync::Notify::new(),
            patrol_jobs_started: std::sync::atomic::AtomicBool::new(false),
            provider_gate_notify: Arc::new(tokio::sync::Notify::new()),
            provider_recovery_notify: Arc::new(tokio::sync::Notify::new()),
            last_healthy_recovery_notify_ms: std::sync::atomic::AtomicU64::new(0),
            prefix_warmup_notify: Arc::new(tokio::sync::Notify::new()),
            congestion_clock_origin: std::sync::OnceLock::new(),
            inference_rt_handle: std::sync::OnceLock::new(),
            self_weak: std::sync::OnceLock::new(),
        });
        if runtime.self_weak.set(Arc::downgrade(&runtime)).is_err() {
            eprintln!("[ha-runtime] self_weak already initialized");
        }
        (runtime, tier_profile)
    }

    fn start_post_recovery_background_loops(
        self: &Arc<Self>,
        tier_profile: ha_operators::system_metrics_op::PowerTierProfile,
    ) {
        self.ensure_storage_layout_dirs();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let rt_bg = Arc::clone(self);
            handle.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                if rt_bg.is_restarting_freeze() {
                    return;
                }
                if let Err(err) = tokio::task::spawn_blocking(move || {
                    rt_bg.cleanup_expired_playground_tmp();
                    if rt_bg.power_tier_profile().daily_backup_retention_days > 0 {
                        rt_bg.ensure_today_daily_backup();
                    }
                })
                .await
                {
                    eprintln!("[ha-runtime][lib] startup cleanup/backup task failed: {err}");
                }
            });
        } else {
            self.cleanup_expired_playground_tmp();
            if self.power_tier_profile().daily_backup_retention_days > 0 {
                self.ensure_today_daily_backup();
            }
        }
        if tier_profile.enable_patrol_comparator {
            self.restore_patrol_subscriptions();
            self.spawn_patrol_comparator_loop();
        }
        self.restore_pending_timers();
        self.mcp_events.restore_subscriptions(self);
        if tier_profile.enable_midnight_memory_consolidator {
            self.spawn_midnight_memory_consolidator();
        }
        let has_enabled_provider = self
            .read_provider()
            .provider_pool
            .values()
            .any(|entry| entry.enabled);
        if tier_profile.enable_background_evolution && has_enabled_provider {
            self.spawn_tech_master_evolution_loop();
        }
        self.spawn_zterm_bridge_loop();
        self.spawn_zterm_relay_host_loop();
        if !self.config.headless && tier_profile.enable_browser_bridge {
            self.spawn_browser_bridge_loop();
        }
        self.spawn_cluster_infra_loop();
        self.spawn_connection_route_prober_loop();
        self.spawn_system_metrics_loop();
        self.spawn_subagent_stall_watchdog();
        self.spawn_storage_retention_loop();
        self.recover_running_design_sessions();
    }

    pub fn new(config: KernelRuntimeConfig, skip_recovery: bool) -> Arc<Self> {
        let (runtime, tier_profile) = Self::build_unrecovered(config, skip_recovery, true);
        runtime.load_and_recover(skip_recovery);
        if let Err(error) = runtime.recover_terminal_cross_machine_ticket_reports() {
            eprintln!("[ha-runtime][cluster] terminal Ticket report recovery failed: {error}");
        }
        if !skip_recovery {
            runtime.start_post_recovery_background_loops(tier_profile);
        }
        runtime
    }

    /// Constructs `KernelRuntime` ready to bind HTTP/SSE immediately (`is_boot_recovery_ready() == false`)
    /// while deferring heavy task WAL replay to `complete_deferred_boot_recovery()`.
    pub fn new_deferred_boot_recovery(config: KernelRuntimeConfig) -> Arc<Self> {
        let (runtime, _tier_profile) = Self::build_unrecovered(config, false, false);
        runtime
    }

    /// Binds the dedicated inference Tokio runtime handle so task execution and turn-lifecycle
    /// spawns invoked from control-plane handlers stay isolated from the HTTP/SSE runtime.
    pub fn bind_inference_runtime(&self, handle: tokio::runtime::Handle) {
        drop(self.inference_rt_handle.set(handle));
    }

    /// Returns the dedicated inference runtime handle when bound, falling back to the ambient
    /// Tokio runtime for single-runtime CLI/test callers.
    pub fn inference_runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.inference_rt_handle
            .get()
            .cloned()
            .or_else(|| tokio::runtime::Handle::try_current().ok())
    }

    pub fn is_boot_recovery_ready(&self) -> bool {
        self.boot_recovery_ready
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Waits up to `timeout` for deferred boot recovery to finish without any lost-wakeup race.
    pub async fn wait_for_boot_recovery(&self, timeout: std::time::Duration) -> bool {
        if self.is_boot_recovery_ready() {
            return true;
        }
        let notified = self.boot_ready_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_boot_recovery_ready() {
            return true;
        }
        tokio::time::timeout(timeout, notified).await.is_ok() && self.is_boot_recovery_ready()
    }

    /// Runs `load_and_recover(false)` on a blocking worker thread, starts post-recovery background
    /// loops, marks the runtime boot-ready, and notifies all waiting HTTP callers and SSE subscribers.
    pub async fn complete_deferred_boot_recovery(self: &Arc<Self>) {
        if self.is_boot_recovery_ready() {
            return;
        }
        let tier_profile = self.power_tier_profile();
        let rt_blocking = Arc::clone(self);
        let join_res = tokio::task::spawn_blocking(move || {
            rt_blocking.load_and_recover(false);
            if let Err(error) = rt_blocking.recover_terminal_cross_machine_ticket_reports() {
                eprintln!("[ha-runtime][cluster] terminal Ticket report recovery failed: {error}");
            }
        })
        .await;
        if let Err(err) = join_res {
            eprintln!("[ha-runtime][boot] deferred boot recovery worker panicked: {err}");
            return;
        }
        if !self.is_restarting_freeze() {
            self.start_post_recovery_background_loops(tier_profile);
        }
        self.boot_recovery_ready
            .store(true, std::sync::atomic::Ordering::Release);
        self.boot_ready_notify.notify_waiters();
        self.bump_tasks_version();
        let updated_gate = self.get_startup_inference_gate();
        self.broadcast_update("runtime.startup_gate_updated", json!(updated_gate));
    }

    pub(crate) fn read_config(&self) -> std::sync::RwLockReadGuard<'_, RuntimeConfigState> {
        self.config_state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_config(&self) -> std::sync::RwLockWriteGuard<'_, RuntimeConfigState> {
        self.config_state.write().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read_workspaces(
        &self,
    ) -> std::sync::RwLockReadGuard<'_, WorkspaceRegistryState> {
        self.workspaces_state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_workspaces(
        &self,
    ) -> std::sync::RwLockWriteGuard<'_, WorkspaceRegistryState> {
        self.workspaces_state.write().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read_scheduler(&self) -> std::sync::RwLockReadGuard<'_, TaskSchedulerState> {
        self.scheduler_state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_scheduler(&self) -> std::sync::RwLockWriteGuard<'_, TaskSchedulerState> {
        self.scheduler_state.write().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read_mailbox(&self) -> std::sync::RwLockReadGuard<'_, MailboxHubState> {
        self.mailbox_state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_mailbox(&self) -> std::sync::RwLockWriteGuard<'_, MailboxHubState> {
        self.mailbox_state.write().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read_exec_pool(&self) -> std::sync::RwLockReadGuard<'_, ManagedExecPoolState> {
        self.exec_pool_state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_exec_pool(&self) -> std::sync::RwLockWriteGuard<'_, ManagedExecPoolState> {
        self.exec_pool_state.write().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read_provider(&self) -> std::sync::RwLockReadGuard<'_, ProviderRouterState> {
        self.provider_state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_provider(&self) -> std::sync::RwLockWriteGuard<'_, ProviderRouterState> {
        self.provider_state.write().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read_patrol(&self) -> std::sync::RwLockReadGuard<'_, PatrolRuntimeState> {
        self.patrol_state.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write_patrol(&self) -> std::sync::RwLockWriteGuard<'_, PatrolRuntimeState> {
        self.patrol_state.write().unwrap_or_else(|e| e.into_inner())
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
        if let Err(err) = ha_types::atomic_fs::atomic_write_str(&skill_path, &updated) {
            eprintln!(
                "[ha-runtime] failed to update {} with browser env: {err}",
                skill_path.display()
            );
        }
    }
}


pub use cluster::{ClusterReadGuard, LocalInfraState};

impl KernelRuntime {
    pub(crate) fn upgrade_arc(&self) -> Option<Arc<Self>> {
        self.self_weak.get().and_then(|w| w.upgrade())
    }
    pub fn store(&self) -> &JsonlStore {
        &self.store
    }
    pub fn has_active_tasks(&self) -> bool {
        !self.read_scheduler().active.is_empty()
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

    /// Resolves the effective context window for a provider/model route from the
    /// `modelContextWindows` runtime setting, then falls back to the global
    /// `context_window_tokens` config. Lookup precedence: `provider/model`, `model`, `provider`.
    pub fn context_window_tokens_for_route(
        &self,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> usize {
        let windows = self.read_config().model_context_windows.clone();
        if windows.is_empty() {
            return self.config.context_window_tokens;
        }
        let (default_provider, default_model) = {
            let provider = self.read_provider();
            (
                provider.default_provider_id.clone(),
                provider.default_model_id.clone(),
            )
        };
        let normalize = |value: Option<&str>| {
            value
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase())
        };
        let pid = normalize(provider_id).or_else(|| normalize(default_provider.as_deref()));
        let mid = normalize(model).or_else(|| normalize(default_model.as_deref()));
        let mut keys: Vec<String> = Vec::with_capacity(3);
        if let (Some(pid), Some(mid)) = (pid.as_deref(), mid.as_deref()) {
            keys.push(format!("{pid}/{mid}"));
        }
        if let Some(mid) = mid.as_deref() {
            keys.push(mid.to_string());
        }
        if let Some(pid) = pid.as_deref() {
            keys.push(pid.to_string());
        }
        keys.iter()
            .find_map(|key| windows.get(key).copied())
            .unwrap_or(self.config.context_window_tokens)
    }

    pub fn context_window_tokens_for_task(
        &self,
        task: Option<&ha_types::TaskSnapshot>,
    ) -> usize {
        let (provider_id, model) = task
            .map(|t| (t.provider_id.as_deref(), t.model_override.as_deref()))
            .unwrap_or((None, None));
        self.context_window_tokens_for_route(provider_id, model)
    }
    pub fn bedrock_tunables(&self) -> ha_types::BedrockTunables {
        self.bedrock_tunables_handle
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn bedrock_tunables_handle(&self) -> Arc<RwLock<ha_types::BedrockTunables>> {
        Arc::clone(&self.bedrock_tunables_handle)
    }
    pub fn sync_bedrock_tunables_handle(&self, next: &ha_types::BedrockTunables) {
        *self
            .bedrock_tunables_handle
            .write()
            .unwrap_or_else(|e| e.into_inner()) = next.clone();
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
        self.store.replay_tail(
            &self.agent_debug_trace_path(agent_key),
            max_entries,
            max_bytes,
        )
    }
}

pub use escalation::EscalateBlockedOptionsInput;
pub(crate) use escalation::ResolveApprovalInput;
pub(crate) use projection::ChatDeliveryAppendInput;
pub use projection::ChatPresentationsAppendInput;
pub use review_gate::ReviewReturnReportInput;
pub(crate) use task_lifecycle::RecordTaskInput;
pub use turn_loop::{SingleTurnCancellableInput, SingleTurnOptionsInput};
pub use workspace::EffectivePermissionInput;
pub use zterm_bridge::ZtermExecDirectInput;

pub use bugs::{BugCreateChipInput, UpdateBugChipInput};
pub use intake::{ReceiveChatMcpInput, ReceiveChatProviderInput};
pub use plugins::{CliTurnOutputSettlementInput, PluginCheckpointRotationInput};
pub use tickets::StructuredTicketCreateInput;
pub use three_tier_backfill::BackfillTaskReport;
