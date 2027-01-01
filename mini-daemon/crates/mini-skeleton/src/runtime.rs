//! `MiniRuntime` Composition Root owning ONE authoritative `Arc<mini_store::JsonlStore>`,
//! `DeclarativeHost`, `PluginHost`, `RunToYieldScheduler`, `SseBroadcaster`,
//! table-driven `boot_recovery` (`mini-operators`), and `ToolRuntimeHooks`.

use crate::dag_executor::{ProviderMode, TurnExecError, TurnOutcome, TurnRequest};
use crate::declarative_host::DeclarativeHost;
use crate::http::sse::SseBroadcaster;
use crate::plugin_host::PluginHost;
use crate::scheduler::RunToYieldScheduler;
use crate::turn_loop::{run_multi_turn_agent, MultiTurnRequest, MultiTurnOutcome};
use crate::util::{log_warn, now_ms, now_rfc3339};
use arc_swap::ArcSwap;
use mini_config::{
    BugRecord, DesignSession, EventScope, JournalEntry, KernelConfigFile, ManagedExecJob,
    MemoryEntry, MemoryEntryStatus, RccConfigFile, SessionRecord, TaskCategory, TaskKind,
    TaskSnapshot, TaskStage, TaskStatus, WorkspaceRecord,
};
use mini_store::{load_rcc_config, JsonlStore, RuntimeSnapshot};
use pipeline_runtime::ontology::CompositeChip;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// Boot recovery report summarizing poison-pill quarantines and lease reconciliations.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BootRecoveryReport {
    pub scanned_tasks: usize,
    pub requeued_tasks: usize,
    pub quarantined_tasks: Vec<String>,
    pub skipped_corrupt_lines: usize,
}

/// Runtime options supplied by CLI or tests.
#[derive(Debug, Clone)]
pub struct MiniRuntimeConfig {
    pub data_root: PathBuf,
    pub ui_root: Option<PathBuf>,
    pub provider_mode: ProviderMode,
    pub plugins_search_dir: Option<PathBuf>,
    pub auto_load_plugins: bool,
    pub watch_declarative: bool,
    pub enable_queue_pump: bool,
}

impl MiniRuntimeConfig {
    pub fn for_data_root(data_root: PathBuf) -> Self {
        Self {
            data_root,
            ui_root: None,
            provider_mode: ProviderMode::Plugin,
            plugins_search_dir: None,
            auto_load_plugins: false,
            watch_declarative: false,
            enable_queue_pump: false,
        }
    }
}

/// Central zero-logic kernel runtime state shared across HTTP handlers, CLI, and tools.
pub struct MiniRuntime {
    pub config: MiniRuntimeConfig,
    pub store: Arc<JsonlStore>,
    pub declarative: Arc<DeclarativeHost>,
    pub plugins: Arc<PluginHost>,
    pub scheduler: Arc<RunToYieldScheduler>,
    pub sse: SseBroadcaster,
    pub exec_jobs: Arc<Mutex<BTreeMap<String, ManagedExecJob>>>,
    pub kernel_config: ArcSwap<KernelConfigFile>,
    pub rcc_config: ArcSwap<Option<RccConfigFile>>,
    pub boot_report: Mutex<BootRecoveryReport>,
    pub boot_ready: AtomicBool,
    pub full_hydration_complete: AtomicBool,
    pub zterm_relay_host_connected: AtomicBool,
    pub restarting_freeze: AtomicBool,
    pub tasks_version: AtomicU64,
    pub queue_notify: Arc<Notify>,
    pub resumed_task_ids: Arc<Mutex<BTreeSet<String>>>,
    pub node_id: String,
    pub role: String,
    pub gateway_port: AtomicU16,
    pub started_at_ms: u64,
    watcher_handle: Mutex<Option<JoinHandle<()>>>,
    pump_handle: Mutex<Option<JoinHandle<()>>>,
    lazy_handle: Mutex<Option<JoinHandle<()>>>,
    relay_handle: Mutex<Option<JoinHandle<()>>>,
    cluster_handle: Mutex<Option<JoinHandle<()>>>,
}

impl MiniRuntime {
    /// Fast sub-second synchronous runtime setup so HTTP listeners can bind immediately
    /// while `complete_deferred_boot` finishes parallel WAL replay and sidecar spawning.
    pub fn boot_deferred(config: MiniRuntimeConfig) -> Result<Arc<Self>, String> {
        fs::create_dir_all(&config.data_root)
            .map_err(|e| format!("create data_root {} failed: {e}", config.data_root.display()))?;
        for sub in ["tasks", "archive", "plugins", "declarative", "releases"] {
            fs::create_dir_all(config.data_root.join(sub))
                .map_err(|e| format!("create subdir {sub} failed: {e}"))?;
        }
        crate::builtin_skills::install_builtin_skills(&config.data_root);

        let store = Arc::new(JsonlStore::new(&config.data_root));
        let declarative = DeclarativeHost::boot(config.data_root.clone())?;
        let plugins = PluginHost::new(config.data_root.clone())?;

        let kernel_cfg = store.load_kernel_config_toml().unwrap_or_else(|err| {
            log_warn("load config.toml fallback to default", err);
            KernelConfigFile::default()
        });
        let rcc_cfg = std::env::var("HOME")
            .ok()
            .and_then(|h| {
                let p = PathBuf::from(h).join(".rcc").join("config.json");
                load_rcc_config(&p).ok().flatten()
            });

        // Preload `workspaces.json` so `/api/workspaces` responds immediately during boot.
        if let Ok(reg) = store.load_workspaces_registry_json() {
            store.set_workspaces_registry_in_memory(reg);
        }

        let watcher = if config.watch_declarative {
            Some(declarative.spawn_watcher(std::time::Duration::from_millis(250)))
        } else {
            None
        };

        let cluster = store.load_cluster_state().unwrap_or_default();
        let (file_node_id, file_role) = crate::zterm_relay::load_node_identity(&config.data_root);
        let node_id = file_node_id
            .or_else(|| (!cluster.local_node_id.is_empty()).then_some(cluster.local_node_id))
            .unwrap_or_else(|| format!("local-{}", std::process::id()));
        let role = file_role
            .or_else(|| (!cluster.role.is_empty()).then_some(cluster.role))
            .unwrap_or_else(|| "primary".to_string());

        Ok(Arc::new(Self {
            config,
            store,
            declarative,
            plugins,
            scheduler: Arc::new(RunToYieldScheduler::default()),
            sse: SseBroadcaster::default(),
            exec_jobs: Arc::new(Mutex::new(BTreeMap::new())),
            kernel_config: ArcSwap::from_pointee(kernel_cfg),
            rcc_config: ArcSwap::from_pointee(rcc_cfg),
            boot_report: Mutex::new(BootRecoveryReport::default()),
            boot_ready: AtomicBool::new(false),
            full_hydration_complete: AtomicBool::new(false),
            zterm_relay_host_connected: AtomicBool::new(false),
            restarting_freeze: AtomicBool::new(false),
            tasks_version: AtomicU64::new(1),
            queue_notify: Arc::new(Notify::new()),
            resumed_task_ids: Arc::new(Mutex::new(BTreeSet::new())),
            node_id,
            role,
            gateway_port: AtomicU16::new(10086),
            started_at_ms: now_ms(),
            watcher_handle: Mutex::new(watcher),
            pump_handle: Mutex::new(None),
            lazy_handle: Mutex::new(None),
            relay_handle: Mutex::new(None),
            cluster_handle: Mutex::new(None),
        }))
    }

    /// Ensure `plugin-http-llm` is loaded and active (with retry for cold AMFI startup).
    pub async fn ensure_http_llm_loaded(&self) -> bool {
        if self.plugins.has_active_sidecar("plugin-http-llm").await {
            return true;
        }
        let Some(dir) = &self.config.plugins_search_dir else {
            return false;
        };
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        self.plugins
            .ensure_plugin_loaded(dir, &exe_dir, "plugin-http-llm")
            .await
    }

    /// Complete deferred boot. When `lazy_background` is true (live `serve`), loads only the
    /// newest 200 hot tasks + `plugin-http-llm` first so `bootReady` and `queue_pump` start
    /// sub-second, then hydrates remaining optional plugins, aux ledgers, and cold tasks lazily.
    pub async fn complete_deferred_boot(
        self: &Arc<Self>,
        lazy_background: bool,
    ) -> Result<(), String> {
        const HOT_TASK_LIMIT: usize = 100;

        let boot_t0 = now_ms();
        let store_c = Arc::clone(&self.store);
        let decl_c = Arc::clone(&self.declarative);

        if lazy_background {
            let (hot_snap, report, resumed_ids) = tokio::task::spawn_blocking(move || {
                let mut snap = store_c
                    .build_hot_snapshot_from_disk(
                        HOT_TASK_LIMIT,
                        crate::projection::fold_legacy_journal_entry,
                    )
                    .map_err(|e| format!("build_hot_snapshot failed: {e}"))?;
                let (report, resumed_ids) = run_boot_recovery(&mut snap, &store_c, &decl_c)?;
                Ok::<_, String>((snap, report, resumed_ids))
            })
            .await
            .map_err(|e| format!("hot boot task join failed: {e}"))??;

            let hot_count = hot_snap.tasks.len();
            let requeued = report.requeued_tasks;
            let quarantined = report.quarantined_tasks.len();
            self.store.replace_snapshot(hot_snap);
            self.sync_active_tasks_index();
            if let Ok(mut guard) = self.boot_report.lock() {
                *guard = report;
            }
            if let Ok(mut guard) = self.resumed_task_ids.lock() {
                guard.extend(resumed_ids);
            }

            if self.config.auto_load_plugins {
                if self.ensure_http_llm_loaded().await {
                    eprintln!("[mini-daemon] priority-loaded plugin-http-llm");
                }
            }

            self.boot_ready.store(true, Ordering::SeqCst);
            let ver = self.bump_tasks_version();
            if let Err(err) = self.sse.publish(
                "boot.ready",
                EventScope::default(),
                &json!({
                    "tasksVersion": ver,
                    "scannedTasks": hot_count,
                    "requeuedTasks": requeued,
                    "quarantinedTasks": quarantined,
                    "elapsedMs": now_ms().saturating_sub(boot_t0),
                }),
            ) {
                log_warn("publish boot.ready sse", err);
            }
            eprintln!(
                "[mini-daemon] hot boot ready in {}ms (active_loaded={hot_count}, requeued={requeued}, quarantined={quarantined})",
                now_ms().saturating_sub(boot_t0)
            );

            if self.config.enable_queue_pump {
                let handle = crate::queue_pump::spawn_queue_pump(Arc::clone(self));
                if let Ok(mut guard) = self.pump_handle.lock() {
                    *guard = Some(handle);
                }
                if let Some(ch) = crate::cluster::spawn_cluster_poll(Arc::clone(self)) {
                    if let Ok(mut guard) = self.cluster_handle.lock() {
                        *guard = Some(ch);
                    }
                }
                self.queue_notify.notify_one();
            }

            // Background hydration: optional plugins + aux ledgers ONLY (never scan dead history!).
            let rt_bg = Arc::clone(self);
            let lazy = tokio::spawn(async move {
                let lazy_t0 = now_ms();
                if rt_bg.config.auto_load_plugins {
                    if let Some(dir) = &rt_bg.config.plugins_search_dir {
                        let exe_dir = std::env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(Path::to_path_buf))
                            .unwrap_or_else(|| PathBuf::from("."));
                        let loaded = rt_bg.plugins.auto_discover_and_load(dir, &exe_dir).await;
                        if !loaded.is_empty() {
                            eprintln!("[mini-daemon] lazy-loaded plugins: {}", loaded.join(", "));
                        }
                    }
                }
                let store_aux = Arc::clone(&rt_bg.store);
                match tokio::task::spawn_blocking(move || {
                    let mut aux = RuntimeSnapshot::empty();
                    store_aux
                        .load_aux_ledgers_into(&mut aux)
                        .map_err(|e| e.to_string())?;
                    let mut jobs_map = BTreeMap::new();
                    if let Ok(jobs) = store_aux.load_managed_exec_jobs() {
                        for j in jobs {
                            jobs_map.insert(j.job_id.clone(), j);
                        }
                    }
                    Ok::<_, String>((aux, jobs_map))
                })
                .await
                {
                    Ok(Ok((aux, jobs_map))) => {
                        let aux_skipped = aux.skipped_truncated_tails + aux.corrupt_lines_count;
                        rt_bg.store.merge_aux_ledgers_in_memory(aux);
                        if let Ok(mut guard) = rt_bg.boot_report.lock() {
                            guard.skipped_corrupt_lines += aux_skipped;
                        }
                        if let Ok(mut guard) = rt_bg.exec_jobs.lock() {
                            for (k, v) in jobs_map {
                                guard.entry(k).or_insert(v);
                            }
                        }
                        rt_bg.bump_tasks_version();
                    }
                    Ok(Err(err)) => log_warn("lazy aux ledger hydration failed", err),
                    Err(err) => log_warn("lazy aux ledger task join failed", err),
                }
                // Background zero-loss scan for older non-terminal tasks + per-project recent history.
                let cold_t0 = now_ms();
                let store_cold = Arc::clone(&rt_bg.store);
                let decl_cold = Arc::clone(&rt_bg.declarative);
                let already_loaded: BTreeSet<String> =
                    rt_bg.store.snapshot().tasks.keys().cloned().collect();
                match tokio::task::spawn_blocking(move || {
                    let (non_term, proj_hist) = store_cold
                        .build_cold_recovery_and_project_tail_snapshot(
                            &already_loaded,
                            20,
                            400,
                            crate::projection::fold_legacy_journal_entry,
                        )
                        .map_err(|e| e.to_string())?;
                    let mut nt_map: BTreeMap<String, TaskSnapshot> = non_term
                        .into_iter()
                        .map(|t| (t.task_id.clone(), t))
                        .collect();
                    let (cold_report, cold_resumed) =
                        recover_task_map(&mut nt_map, &store_cold, &decl_cold)?;
                    let recovered_list: Vec<TaskSnapshot> = nt_map.into_values().collect();
                    Ok::<_, String>((recovered_list, proj_hist, cold_report, cold_resumed))
                })
                .await
                {
                    Ok(Ok((recovered_nt, proj_hist, cold_report, cold_resumed))) => {
                        let nt_count = recovered_nt.len();
                        let hist_count = proj_hist.len();
                        rt_bg.store.merge_cold_tasks_in_memory(recovered_nt);
                        rt_bg.store.merge_cold_tasks_in_memory(proj_hist);
                        if let Ok(mut guard) = rt_bg.boot_report.lock() {
                            guard.requeued_tasks += cold_report.requeued_tasks;
                            guard.quarantined_tasks.extend(cold_report.quarantined_tasks);
                            guard.skipped_corrupt_lines += cold_report.skipped_corrupt_lines;
                        }
                        if let Ok(mut guard) = rt_bg.resumed_task_ids.lock() {
                            guard.extend(cold_resumed);
                        }
                        rt_bg.full_hydration_complete.store(true, Ordering::SeqCst);
                        rt_bg.sync_active_tasks_index();
                        let ver = rt_bg.bump_tasks_version();
                        let total_loaded = rt_bg.store.snapshot().tasks.len();
                        if let Err(err) = rt_bg.sse.publish(
                            "boot.hydrated",
                            EventScope::default(),
                            &json!({
                                "tasksVersion": ver,
                                "nonTerminalRecovered": nt_count,
                                "projectHistoryLoaded": hist_count,
                                "totalLoaded": total_loaded,
                                "elapsedMs": now_ms().saturating_sub(cold_t0),
                            }),
                        ) {
                            log_warn("publish boot.hydrated sse", err);
                        }
                        eprintln!(
                            "[mini-daemon] background full task hydration complete in {}ms (non_terminal={nt_count}, project_history={hist_count}, total_loaded={total_loaded})",
                            now_ms().saturating_sub(cold_t0)
                        );
                        rt_bg.queue_notify.notify_one();
                    }
                    Ok(Err(err)) => {
                        log_warn("background cold task hydration failed", err);
                        rt_bg.full_hydration_complete.store(true, Ordering::SeqCst);
                    }
                    Err(err) => {
                        log_warn("background cold task hydration join failed", err);
                        rt_bg.full_hydration_complete.store(true, Ordering::SeqCst);
                    }
                }
                eprintln!(
                    "[mini-daemon] lazy aux hydration complete in {}ms",
                    now_ms().saturating_sub(lazy_t0)
                );
            });
            if let Ok(mut guard) = self.lazy_handle.lock() {
                *guard = Some(lazy);
            }
            return Ok(());
        }

        let (snap, report, resumed_ids, jobs_map) = tokio::task::spawn_blocking(move || {
            let mut snap = store_c
                .build_snapshot_from_disk(crate::projection::fold_legacy_journal_entry)
                .map_err(|e| format!("rebuild_snapshot failed: {e}"))?;
            let (report, resumed_ids) = run_boot_recovery(&mut snap, &store_c, &decl_c)?;
            let mut jobs_map = BTreeMap::new();
            if let Ok(jobs) = store_c.load_managed_exec_jobs() {
                for j in jobs {
                    jobs_map.insert(j.job_id.clone(), j);
                }
            }
            Ok::<_, String>((snap, report, resumed_ids, jobs_map))
        })
        .await
        .map_err(|e| format!("deferred boot task join failed: {e}"))??;

        let scanned = report.scanned_tasks;
        let requeued = report.requeued_tasks;
        let quarantined = report.quarantined_tasks.len();
        self.store.replace_snapshot(snap);
        if let Ok(mut guard) = self.boot_report.lock() {
            *guard = report;
        }
        if let Ok(mut guard) = self.resumed_task_ids.lock() {
            guard.extend(resumed_ids);
        }
        if let Ok(mut guard) = self.exec_jobs.lock() {
            *guard = jobs_map;
        }

        if self.config.auto_load_plugins {
            if let Some(dir) = &self.config.plugins_search_dir {
                let exe_dir = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
                    .unwrap_or_else(|| PathBuf::from("."));
                let loaded = self.plugins.auto_discover_and_load(dir, &exe_dir).await;
                if !loaded.is_empty() {
                    eprintln!("[mini-daemon] auto-loaded plugins: {}", loaded.join(", "));
                }
            }
        }

        self.boot_ready.store(true, Ordering::SeqCst);
        let ver = self.bump_tasks_version();
        if let Err(err) = self.sse.publish(
            "boot.ready",
            EventScope::default(),
            &json!({
                "tasksVersion": ver,
                "scannedTasks": scanned,
                "requeuedTasks": requeued,
                "quarantinedTasks": quarantined,
                "elapsedMs": now_ms().saturating_sub(boot_t0),
            }),
        ) {
            log_warn("publish boot.ready sse", err);
        }
        eprintln!(
            "[mini-daemon] boot ready in {}ms (scanned={scanned}, requeued={requeued}, quarantined={quarantined})",
            now_ms().saturating_sub(boot_t0)
        );

        if self.config.enable_queue_pump {
            let handle = crate::queue_pump::spawn_queue_pump(Arc::clone(self));
            if let Ok(mut guard) = self.pump_handle.lock() {
                *guard = Some(handle);
            }
            if let Some(ch) = crate::cluster::spawn_cluster_poll(Arc::clone(self)) {
                if let Ok(mut guard) = self.cluster_handle.lock() {
                    *guard = Some(ch);
                }
            }
            self.queue_notify.notify_one();
        }
        Ok(())
    }

    /// Boot the runtime synchronously (used by tests and one-shot CLI commands).
    pub async fn boot(config: MiniRuntimeConfig) -> Result<Arc<Self>, String> {
        let rt = Self::boot_deferred(config)?;
        rt.complete_deferred_boot(false).await?;
        Ok(rt)
    }

    pub fn boot_report_snapshot(&self) -> BootRecoveryReport {
        self.boot_report
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn gateway_port(&self) -> u16 {
        self.gateway_port.load(Ordering::Relaxed)
    }

    pub fn set_gateway_port(&self, port: u16) {
        self.gateway_port.store(port, Ordering::Relaxed);
        self.plugins.set_gateway_port(port);
    }

    pub fn set_relay_handle(&self, handle: JoinHandle<()>) {
        if let Ok(mut guard) = self.relay_handle.lock() {
            *guard = Some(handle);
        }
    }

    pub fn abort_relay(&self) {
        self.zterm_relay_host_connected.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.relay_handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        if let Ok(mut guard) = self.cluster_handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }

    /// Persist currently live non-archived task IDs (plus pause/gate-protected IDs)
    /// into `active-tasks-index.json`. Before `full_hydration_complete` finishes, unions with
    /// existing on-disk index entries so hot boot NEVER drops older active tasks.
    pub fn sync_active_tasks_index(&self) {
        let mut ids: BTreeSet<String> = self
            .store
            .snapshot()
            .tasks
            .values()
            .filter(|t| {
                !crate::projection::is_task_archived(t)
                    && !matches!(
                        t.status,
                        TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                    )
            })
            .map(|t| t.task_id.clone())
            .collect();
        if !self.full_hydration_complete.load(Ordering::SeqCst) {
            ids.extend(self.store.load_active_task_ids());
        }
        ids.extend(self.store.collect_protected_pause_and_gate_task_ids());
        let sorted: Vec<String> = ids.into_iter().collect();
        if let Err(err) = self.store.save_active_task_ids(&sorted) {
            log_warn("save active-tasks-index.json", err);
        }
    }

    pub fn data_root(&self) -> &Path {
        &self.config.data_root
    }

    pub fn bump_tasks_version(&self) -> u64 {
        self.tasks_version.fetch_add(1, Ordering::SeqCst).saturating_add(1)
    }

    pub fn snapshot(&self) -> Arc<RuntimeSnapshot> {
        self.store.snapshot()
    }

    /// Execute one declarative reasoning turn while pinning `Arc<DeclarativeSnapshot>`.
    pub async fn run_turn(self: &Arc<Self>, req: TurnRequest) -> Result<TurnOutcome, TurnExecError> {
        let pinned = self.declarative.snapshot();
        let outcome = crate::dag_executor::execute_reasoning_turn(
            pinned,
            Arc::clone(&self.plugins),
            self.config.provider_mode,
            req,
        )
        .await?;
        if let Err(err) = self.sse.publish(
            "turn.completed",
            EventScope::default(),
            &json!({
                "taskId": outcome.task_id,
                "bundleVersion": outcome.pinned_bundle_version,
                "bundleRevision": outcome.pinned_bundle_revision,
                "backend": outcome.backend_used,
            }),
        ) {
            log_warn("publish turn.completed sse", err);
        }
        Ok(outcome)
    }

    /// Execute a real multi-turn streaming agent loop with tools, steer/stop, and compaction.
    pub async fn run_multi_turn(
        self: &Arc<Self>,
        req: MultiTurnRequest,
    ) -> Result<MultiTurnOutcome, TurnExecError> {
        run_multi_turn_agent(Arc::clone(self), req).await
    }

    /// Persist a task snapshot atomically via `mini_store` and publish SSE update.
    pub fn upsert_task(&self, task: TaskSnapshot) -> Result<TaskSnapshot, String> {
        self.upsert_task_with_event(task, "task.snapshot")
    }

    fn upsert_task_with_event(
        &self,
        task: TaskSnapshot,
        journal_kind: &str,
    ) -> Result<TaskSnapshot, String> {
        self.store.save_task(&task).map_err(|e| e.to_string())?;
        let mut data = BTreeMap::from([
            ("title".to_string(), json!(task.title)),
            ("directive".to_string(), json!(task.directive)),
            ("status".to_string(), json!(task.status)),
            ("stage".to_string(), json!(task.stage)),
            ("currentOwner".to_string(), json!(task.current_owner)),
            ("creatorId".to_string(), json!(task.creator_id)),
            ("ownerEpoch".to_string(), json!(task.owner_epoch)),
        ]);
        if let Some(pid) = &task.project_id {
            data.insert("projectId".to_string(), json!(pid));
        }
        if let Some(parent) = &task.parent_task_id {
            data.insert("parentTaskId".to_string(), json!(parent));
        }
        if let Err(err) = self.store.append_journal_entry(&task.task_id, journal_kind, data) {
            log_warn(&format!("append {journal_kind} journal"), err);
        }
        if journal_kind == "task.created" && task.status == TaskStatus::Queued {
            if let Err(err) = self.store.append_journal_entry(
                &task.task_id,
                "task.queued",
                BTreeMap::from([("reason".to_string(), json!("task_created"))]),
            ) {
                log_warn("append task.queued journal", err);
            }
        }
        self.publish_task_updated_inline(&task);
        if task.status == TaskStatus::Queued {
            self.queue_notify.notify_one();
        }
        self.sync_active_tasks_index();
        Ok(task)
    }

    pub fn create_task(
        &self,
        title: String,
        directive: String,
        project_id: Option<String>,
        owner: Option<String>,
    ) -> Result<TaskSnapshot, String> {
        self.create_task_with_parent(title, directive, project_id, owner, None)
    }

    pub fn create_task_with_parent(
        &self,
        title: String,
        directive: String,
        project_id: Option<String>,
        owner: Option<String>,
        parent_task_id: Option<String>,
    ) -> Result<TaskSnapshot, String> {
        let ts = now_rfc3339();
        let task_id = format!("task-{}", uuid::Uuid::new_v4().simple());
        let owner_key = owner.unwrap_or_else(|| {
            project_id
                .as_deref()
                .map(|p| format!("{p}:explicit"))
                .unwrap_or_else(|| "global:ceo".to_string())
        });
        let task = TaskSnapshot {
            task_id,
            title,
            directive,
            project_id,
            parent_task_id,
            ticket_id: None,
            bug_ids: Vec::new(),
            status: TaskStatus::Queued,
            stage: TaskStage::Dispatching,
            category: TaskCategory::Standard,
            kind: TaskKind::Work,
            current_owner: owner_key,
            creator_id: "human".to_string(),
            owner_epoch: 1,
            turn_count: 0,
            crash_count: 0,
            retry_count: 0,
            quarantined: false,
            pending_ask: None,
            pending_approval: None,
            last_error: None,
            checkpoints: Vec::new(),
            review_receipts: Vec::new(),
            created_at: ts.clone(),
            updated_at: ts,
            extra: BTreeMap::new(),
        };
        self.upsert_task_with_event(task, "task.created")
    }

    pub fn append_task_journal(
        &self,
        task_id: &str,
        kind: &str,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, String> {
        self.store
            .append_journal_entry(task_id, kind, data)
            .map_err(|e| e.to_string())
    }

    pub fn read_task_journal(&self, task_id: &str) -> Vec<JournalEntry> {
        self.store
            .read_journal(task_id)
            .map(|r| r.records)
            .unwrap_or_default()
    }

    pub fn append_bug(&self, bug: BugRecord) -> Result<BugRecord, String> {
        self.store.upsert_bug(&bug).map_err(|e| e.to_string())?;
        Ok(bug)
    }

    pub fn append_session(&self, session: SessionRecord) -> Result<SessionRecord, String> {
        self.store
            .upsert_session(&session)
            .map_err(|e| e.to_string())?;
        Ok(session)
    }

    pub fn append_design(&self, design: DesignSession) -> Result<DesignSession, String> {
        self.store
            .upsert_design(&design)
            .map_err(|e| e.to_string())?;
        if let Err(err) = self.store.save_design_file(&design) {
            log_warn("save design file", err);
        }
        Ok(design)
    }

    pub fn append_memory(&self, mem: MemoryEntry) -> Result<MemoryEntry, String> {
        self.store.upsert_memory(&mem).map_err(|e| e.to_string())?;
        Ok(mem)
    }

    pub fn register_workspace(&self, ws: WorkspaceRecord) -> Result<WorkspaceRecord, String> {
        self.store
            .upsert_workspace(&ws)
            .map_err(|e| e.to_string())?;
        let all: Vec<WorkspaceRecord> = self.store.snapshot().workspaces.values().cloned().collect();
        if let Err(err) = self.store.save_workspaces_json(&all) {
            log_warn("sync workspaces.json", err);
        }
        Ok(ws)
    }

    pub fn pending_memories(&self) -> Vec<MemoryEntry> {
        self.store
            .snapshot()
            .memory
            .values()
            .filter(|m| m.status == MemoryEntryStatus::Pending)
            .cloned()
            .collect()
    }

    pub fn state_snapshot_json(&self) -> Value {
        crate::projection::build_ui_state_snapshot(self, 150)
    }

    pub fn resolved_ui_root(&self) -> Option<PathBuf> {
        self.plugins
            .upgrade
            .active_ui_dir()
            .or_else(|| self.config.ui_root.clone())
    }

    pub async fn shutdown(&self) {
        self.zterm_relay_host_connected.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.relay_handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        if let Ok(mut guard) = self.cluster_handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        if let Ok(mut guard) = self.lazy_handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        if let Ok(mut guard) = self.pump_handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        if let Ok(mut guard) = self.watcher_handle.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
        self.plugins.shutdown_all().await;
    }
}

fn recover_task_map(
    tasks: &mut BTreeMap<String, TaskSnapshot>,
    store: &JsonlStore,
    declarative: &DeclarativeHost,
) -> Result<(BootRecoveryReport, Vec<String>), String> {
    let mut report = BootRecoveryReport::default();
    let mut resumed_ids = Vec::new();
    let tunables = declarative.snapshot().bundle.tunables.storage_and_boot.clone();
    let pause = crate::pause_control::reconcile_pause_state_in_store(store, tasks);
    let gate = crate::pause_control::StartupInferenceGateState::load_from_store(store);

    let chip = mini_operators::boot_reconcile_chip();
    let policy = mini_operators::BootReconcilePolicy {
        guard: mini_operators::GuardPolicy {
            poison_crash_threshold: tunables.poison_pill_crash_threshold,
            poison_retry_threshold: tunables.poison_pill_retry_threshold,
            ..mini_operators::DEFAULT_GUARD_POLICY
        },
        ..mini_operators::DEFAULT_BOOT_RECONCILE_POLICY
    };

    let parents_with_live_children: BTreeSet<String> = tasks
        .values()
        .filter(|child| {
            !crate::projection::is_task_archived(child)
                && !matches!(
                    child.status,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                )
        })
        .filter_map(|child| child.parent_task_id.clone())
        .collect();

    for task in tasks.values_mut() {
        report.scanned_tasks += 1;
        let archived = crate::projection::is_task_archived(task);
        let is_terminal = archived
            || matches!(
                task.status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            );
        if archived {
            continue;
        }
        let ak = crate::pause_control::infer_task_agent_key(task);
        if pause.is_task_paused(task, &ak) || gate.is_task_gated(&task.task_id) {
            continue;
        }
        let waiting_human = task.status == TaskStatus::Waiting && task.pending_ask.is_some();
        let outcome = chip
            .run(
                &policy,
                mini_operators::BootReconcileRequest {
                    is_terminal,
                    waiting_human,
                    crash_count: task.crash_count,
                    retry_count: task.retry_count,
                    recent_startup_crashes: 0,
                    task_age_days: 0,
                    hours_since_compaction: 0,
                    current_epoch: task.owner_epoch,
                    last_applied_epoch: task.owner_epoch,
                },
            )
            .map_err(|e| format!("boot_reconcile_chip failed for {}: {e}", task.task_id))?;

        let is_orphan_waiting = task.status == TaskStatus::Waiting
            && task.pending_ask.is_none()
            && task.pending_approval.is_none()
            && !parents_with_live_children.contains(&task.task_id)
            && !task.directive.trim().is_empty();
        let is_rec_blocked = crate::queue_pump::is_recoverable_blocked_task(task)
            && task.crash_count < tunables.poison_pill_crash_threshold;

        // Mutate in memory only so boot recovery never pollutes legacy `tasks/<id>/snapshot.json`.
        if outcome.quarantine_poison_pill && !is_rec_blocked {
            task.quarantined = true;
            task.status = TaskStatus::Blocked;
            task.stage = TaskStage::BlockedEscalated;
            task.owner_epoch = outcome.next_epoch.max(task.owner_epoch.saturating_add(1));
            report.quarantined_tasks.push(task.task_id.clone());
        } else if !is_terminal
            && (task.status == TaskStatus::Running
                || (task.status == TaskStatus::Created && !task.directive.trim().is_empty())
                || is_orphan_waiting
                || is_rec_blocked)
        {
            if is_rec_blocked {
                task.retry_count = 0;
            }
            task.status = TaskStatus::Queued;
            task.stage = TaskStage::Dispatching;
            task.owner_epoch = outcome.next_epoch;
            report.requeued_tasks += 1;
            resumed_ids.push(task.task_id.clone());
        }
    }
    Ok((report, resumed_ids))
}

fn run_boot_recovery(
    snap: &mut RuntimeSnapshot,
    store: &JsonlStore,
    declarative: &DeclarativeHost,
) -> Result<(BootRecoveryReport, Vec<String>), String> {
    let (mut report, resumed_ids) = recover_task_map(&mut snap.tasks, store, declarative)?;
    report.skipped_corrupt_lines = snap.skipped_truncated_tails + snap.corrupt_lines_count;
    Ok((report, resumed_ids))
}
