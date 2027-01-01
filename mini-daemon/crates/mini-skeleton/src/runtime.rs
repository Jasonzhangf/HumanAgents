//! `MiniRuntime` Composition Root owning ONE authoritative `Arc<mini_store::JsonlStore>`,
//! `DeclarativeHost`, `PluginHost`, `RunToYieldScheduler`, `SseBroadcaster`,
//! table-driven `boot_recovery` (`mini-operators`), and `ToolRuntimeHooks`.

use crate::dag_executor::{ProviderMode, TurnExecError, TurnOutcome, TurnRequest};
use crate::declarative_host::DeclarativeHost;
use crate::http::sse::SseBroadcaster;
use crate::plugin_host::PluginHost;
use crate::scheduler::RunToYieldScheduler;
use crate::tools::{build_bug_record, ToolRuntimeHooks};
use crate::turn_loop::{run_multi_turn_agent, MultiTurnRequest, MultiTurnOutcome};
use crate::util::{log_warn, now_ms, now_rfc3339};
use arc_swap::ArcSwap;
use mini_config::{
    BugRecord, BugStatus, CheckpointData, DesignSession, EventScope, JournalEntry,
    KernelConfigFile, ManagedExecJob, MemoryEntry, MemoryEntryStatus, MessageRole, ModelMessage,
    PendingAsk, RccConfigFile, SessionRecord, TaskCategory, TaskKind, TaskSnapshot, TaskStage,
    TaskStatus, WorkspaceRecord,
};
use mini_store::{load_rcc_config, JsonlStore, RuntimeSnapshot};
use pipeline_runtime::ontology::CompositeChip;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
    pub restarting_freeze: AtomicBool,
    pub tasks_version: AtomicU64,
    pub queue_notify: Arc<Notify>,
    pub resumed_task_ids: Arc<Mutex<BTreeSet<String>>>,
    pub node_id: String,
    pub role: String,
    pub started_at_ms: u64,
    watcher_handle: Mutex<Option<JoinHandle<()>>>,
    pump_handle: Mutex<Option<JoinHandle<()>>>,
    lazy_handle: Mutex<Option<JoinHandle<()>>>,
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
        let node_id = if cluster.local_node_id.is_empty() {
            format!("local-{}", std::process::id())
        } else {
            cluster.local_node_id
        };
        let role = if cluster.role.is_empty() {
            "primary".to_string()
        } else {
            cluster.role
        };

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
            restarting_freeze: AtomicBool::new(false),
            tasks_version: AtomicU64::new(1),
            queue_notify: Arc::new(Notify::new()),
            resumed_task_ids: Arc::new(Mutex::new(BTreeSet::new())),
            node_id,
            role,
            started_at_ms: now_ms(),
            watcher_handle: Mutex::new(watcher),
            pump_handle: Mutex::new(None),
            lazy_handle: Mutex::new(None),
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
                let (report, resumed_ids) = run_boot_recovery(&mut snap, &decl_c)?;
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
            let (report, resumed_ids) = run_boot_recovery(&mut snap, &decl_c)?;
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

    /// Persist currently live non-archived task IDs into `active-tasks-index.json`.
    pub fn sync_active_tasks_index(&self) {
        let ids: Vec<String> = self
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
        if let Err(err) = self.store.save_active_task_ids(&ids) {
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
        self.store.save_task(&task).map_err(|e| e.to_string())?;
        let mut data = BTreeMap::from([
            ("title".to_string(), json!(task.title)),
            ("directive".to_string(), json!(task.directive)),
            ("status".to_string(), json!(task.status)),
            ("stage".to_string(), json!(task.stage)),
            ("currentOwner".to_string(), json!(task.current_owner)),
            ("ownerEpoch".to_string(), json!(task.owner_epoch)),
        ]);
        if let Some(pid) = &task.project_id {
            data.insert("projectId".to_string(), json!(pid));
        }
        if let Err(err) = self.store.append_journal_entry(&task.task_id, "task.snapshot", data) {
            log_warn("append task.snapshot journal", err);
        }
        let ver = self.bump_tasks_version();
        let snap = self.store.snapshot();
        let all_tasks: Vec<_> = snap.tasks.values().collect();
        let projection = crate::projection::build_ui_projection(&all_tasks, ver);
        if let Err(err) = self.sse.publish(
            "task.updated",
            EventScope::from_project_agent(task.project_id.as_deref(), Some(&task.current_owner)),
            &json!({
                "taskId": task.task_id,
                "status": task.status,
                "stage": task.stage,
                "ownerEpoch": task.owner_epoch,
                "tasksVersion": ver,
                "task": crate::projection::project_task_for_ui(&task),
                "projection": projection,
            }),
        ) {
            log_warn("publish task.updated sse", err);
        }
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
        self.upsert_task(task)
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

impl ToolRuntimeHooks for MiniRuntime {
    fn spawn_child_task(
        &self,
        parent_task_id: &str,
        title: String,
        directive: String,
        project_id: Option<String>,
        owner: Option<String>,
    ) -> Result<Value, String> {
        let child = self.create_task_with_parent(
            title,
            directive,
            project_id,
            owner,
            Some(parent_task_id.to_string()),
        )?;
        Ok(json!({ "task": child }))
    }

    fn send_task_message(&self, target_task_id: &str, message: &str, steer: bool) -> Result<Value, String> {
        let signaled = if steer {
            self.scheduler.steer(target_task_id, message)
        } else {
            false
        };
        let entry = self.append_task_journal(
            target_task_id,
            "task.steered",
            BTreeMap::from([("message".to_string(), json!(message))]),
        )?;
        Ok(json!({ "taskId": target_task_id, "signaled": signaled, "journal": entry }))
    }

    fn stop_task(&self, target_task_id: &str, reason: &str) -> Result<Value, String> {
        let signaled = self.scheduler.stop(target_task_id, reason);
        let updated = self
            .store
            .cas_update_task(target_task_id, self.store.snapshot().tasks.get(target_task_id).map(|t| t.owner_epoch).unwrap_or(1), |t| {
                t.status = TaskStatus::Stopped;
                t.stage = TaskStage::Closed;
            })
            .map_err(|e| e.to_string())?;
        Ok(json!({ "taskId": target_task_id, "signaled": signaled, "status": updated.status }))
    }

    fn query_children(&self, parent_task_id: &str) -> Value {
        let children: Vec<_> = self
            .store
            .snapshot()
            .tasks
            .values()
            .filter(|t| t.parent_task_id.as_deref() == Some(parent_task_id))
            .cloned()
            .collect();
        json!({ "parentTaskId": parent_task_id, "children": children })
    }

    fn task_op(&self, task_id: &str, op: &str, args: &Value) -> Result<Value, String> {
        let snap = self.store.snapshot();
        let existing = snap
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        if op == "inspect_stall" {
            return Ok(self.scheduler.inspect_stall(task_id));
        }
        let next_status = crate::tools::parse_task_status_hint(op);
        let updated = self
            .store
            .cas_update_task(task_id, existing.owner_epoch, |t| {
                if let Some(st) = next_status {
                    t.status = st;
                }
                if let Some(owner) = args.get("owner").and_then(Value::as_str) {
                    t.current_owner = owner.to_string();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(json!({ "task": updated }))
    }

    fn persist_pending_ask(&self, task_id: &str, ask: PendingAsk) -> Result<Value, String> {
        let existing = self.store.snapshot().tasks.get(task_id).cloned();
        if let Some(t) = existing {
            let updated = self
                .store
                .cas_update_task(task_id, t.owner_epoch, |task| {
                    task.status = TaskStatus::Waiting;
                    task.stage = TaskStage::WaitingUser;
                    task.pending_ask = Some(ask.clone());
                })
                .map_err(|e| e.to_string())?;
            if let Err(err) = self.sse.publish(
                "task.waiting_user",
                EventScope::from_project_agent(updated.project_id.as_deref(), Some(&updated.current_owner)),
                &json!({ "taskId": task_id, "question": ask.question }),
            ) {
                log_warn("publish task.waiting_user", err);
            }
            Ok(json!({ "requiresHuman": true, "taskId": task_id, "pendingAsk": ask }))
        } else {
            Ok(json!({ "requiresHuman": true, "taskId": task_id, "pendingAsk": ask }))
        }
    }

    fn deliver_user_reply(
        &self,
        task_id: &str,
        agent_key: &str,
        text: &str,
        present: bool,
        title: Option<&str>,
    ) -> Result<Value, String> {
        let msg = ModelMessage {
            role: MessageRole::Assistant,
            content: text.to_string(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            extra: BTreeMap::from([
                ("present".to_string(), json!(present)),
                ("title".to_string(), json!(title)),
            ]),
        };
        if let Err(err) = self.store.append_chat_message(agent_key, task_id, &msg) {
            log_warn("append assistant chat message", err);
        }
        if let Err(err) = self.sse.publish(
            if present { "user.present" } else { "user.reply" },
            EventScope::from_project_agent(None, Some(agent_key)),
            &json!({ "taskId": task_id, "text": text, "title": title }),
        ) {
            log_warn("publish user reply sse", err);
        }
        Ok(json!({ "delivered": true, "present": present, "title": title, "text": text }))
    }

    fn save_checkpoint(&self, task_id: &str, cp: CheckpointData) -> Result<Value, String> {
        self.store
            .save_checkpoint(task_id, &cp)
            .map_err(|e| e.to_string())?;
        Ok(json!({ "saved": true, "checkpoint": cp }))
    }

    fn list_checkpoints(&self, task_id: &str) -> Value {
        let cps = self.store.list_checkpoints(task_id).unwrap_or_default();
        json!({ "taskId": task_id, "checkpoints": cps })
    }

    fn ledger_op(&self, op: &str, args: &Value) -> Result<Value, String> {
        match op {
            "bug.list" => Ok(json!({ "bugs": self.store.snapshot().bugs.values().cloned().collect::<Vec<_>>() })),
            "bug.create" => {
                let id = args
                    .get("bugId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("BUG-{}", uuid::Uuid::new_v4().simple()));
                let saved = self.append_bug(build_bug_record(id, args))?;
                Ok(json!({ "bug": saved }))
            }
            "bug.update" => {
                let id = args.get("bugId").and_then(Value::as_str).ok_or("missing `bugId`")?;
                let mut bug = self
                    .store
                    .snapshot()
                    .bugs
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| build_bug_record(id.to_string(), args));
                if args.get("status").and_then(Value::as_str) == Some("resolved") {
                    bug.status = BugStatus::Resolved;
                }
                if args.get("status").and_then(Value::as_str) == Some("closed") {
                    bug.status = BugStatus::Closed;
                }
                bug.updated_at = now_rfc3339();
                Ok(json!({ "bug": self.append_bug(bug)? }))
            }
            "memory.list" => Ok(json!({ "memories": self.store.snapshot().memory.values().cloned().collect::<Vec<_>>() })),
            "workspace.list" => Ok(json!({ "workspaces": self.store.snapshot().workspaces.values().cloned().collect::<Vec<_>>() })),
            "design.list" => Ok(json!({ "designs": self.store.snapshot().designs.values().cloned().collect::<Vec<_>>() })),
            "board.list" => {
                let scope = args.get("projectId").and_then(Value::as_str).unwrap_or("global");
                let msgs = self.store.read_scoped_board(scope).map_err(|e| e.to_string())?;
                Ok(json!({ "scope": scope, "messages": msgs }))
            }
            "board.post" => {
                let project_id = args.get("projectId").and_then(Value::as_str).unwrap_or("global");
                let raw_scope = args.get("scope").and_then(Value::as_str).unwrap_or("project");
                let entry = mini_config::BoardEntry {
                    root_task_id: args.get("rootTaskId").and_then(Value::as_str).unwrap_or(project_id).to_string(),
                    author_agent_key: args.get("author").and_then(Value::as_str).unwrap_or("worker").to_string(),
                    kind: args.get("kind").and_then(Value::as_str).unwrap_or("post").to_string(),
                    body: args.get("body").and_then(Value::as_str).unwrap_or("").to_string(),
                    ..mini_config::BoardEntry::default()
                };
                let (saved, woken) = crate::board_ticket::post_scoped_board_message(self, raw_scope, project_id, entry)?;
                Ok(json!({ "entry": saved, "woken": woken }))
            }
            "ticket.list" => {
                let items = self.store.list_tickets().map_err(|e| e.to_string())?;
                Ok(json!({ "tickets": items }))
            }
            "ticket.get" => {
                let id = args.get("ticketId").and_then(Value::as_str).ok_or("missing `ticketId`")?;
                let item = self.store.get_ticket(id).map_err(|e| e.to_string())?;
                Ok(json!({ "ticket": item }))
            }
            "ticket.op" => {
                let id = args.get("ticketId").and_then(Value::as_str).ok_or("missing `ticketId`")?;
                let sub = args.get("ticketOp").and_then(Value::as_str).unwrap_or("ticket.update");
                crate::board_ticket::apply_ticket_op(self, id, sub, args)
            }
            "bug.dispatch_ticket" => {
                let id = args.get("bugId").and_then(Value::as_str).ok_or("missing `bugId`")?;
                crate::board_ticket::dispatch_bug_to_ticket(self, id, args)
            }
            other => Err(format!("unsupported ledger.op `{other}`")),
        }
    }
}

fn recover_task_map(
    tasks: &mut BTreeMap<String, TaskSnapshot>,
    declarative: &DeclarativeHost,
) -> Result<(BootRecoveryReport, Vec<String>), String> {
    let mut report = BootRecoveryReport::default();
    let mut resumed_ids = Vec::new();
    let tunables = declarative.snapshot().bundle.tunables.storage_and_boot.clone();

    let chip = mini_operators::boot_reconcile_chip();
    let policy = mini_operators::BootReconcilePolicy {
        guard: mini_operators::GuardPolicy {
            poison_crash_threshold: tunables.poison_pill_crash_threshold,
            poison_retry_threshold: tunables.poison_pill_retry_threshold,
            ..mini_operators::DEFAULT_GUARD_POLICY
        },
        ..mini_operators::DEFAULT_BOOT_RECONCILE_POLICY
    };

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

        // Mutate in memory only so boot recovery never pollutes legacy `tasks/<id>/snapshot.json`.
        if outcome.quarantine_poison_pill {
            task.quarantined = true;
            task.status = TaskStatus::Blocked;
            task.stage = TaskStage::BlockedEscalated;
            task.owner_epoch = outcome.next_epoch.max(task.owner_epoch.saturating_add(1));
            report.quarantined_tasks.push(task.task_id.clone());
        } else if !is_terminal && task.status == TaskStatus::Running {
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
    declarative: &DeclarativeHost,
) -> Result<(BootRecoveryReport, Vec<String>), String> {
    let (mut report, resumed_ids) = recover_task_map(&mut snap.tasks, declarative)?;
    report.skipped_corrupt_lines = snap.skipped_truncated_tails + snap.corrupt_lines_count;
    Ok((report, resumed_ids))
}
