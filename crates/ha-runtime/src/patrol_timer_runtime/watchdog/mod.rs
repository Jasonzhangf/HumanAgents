//! Owns runtime scope diagnostics and watchdog coordination for stalled work.
//! Startup diagnostics and the watchdog loop compose `anomaly_repair` and `stall_detect`.
//! Applies recovery through runtime lifecycle services; pure scope diagnosis stays
//! in `ha-operators`, separate from model turn execution.
use super::*;

mod anomaly_repair;
mod stall_detect;

const WATCHDOG_WOKEN_STATE_FILE: &str = "watchdog-woken-state.json";
const MAX_PERSISTED_WATCHDOG_WOKEN_ENTRIES: usize = 2_048;

fn watchdog_woken_persist_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

impl KernelRuntime {
    pub(crate) fn load_watchdog_woken_state(data_root: &std::path::Path) -> HashMap<String, String> {
        let _guard = watchdog_woken_persist_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let path = data_root.join(WATCHDOG_WOKEN_STATE_FILE);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return HashMap::new();
        };
        serde_json::from_str::<HashMap<String, String>>(&raw).unwrap_or_default()
    }

    pub(crate) fn persist_watchdog_woken_state(&self) {
        let snapshot: BTreeMap<String, String> = {
            let st = self.read_state();
            if st.patrol_woken_parents.len() <= MAX_PERSISTED_WATCHDOG_WOKEN_ENTRIES {
                st.patrol_woken_parents
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            } else {
                let mut pairs: Vec<(String, String)> = st
                    .patrol_woken_parents
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                pairs
                    .into_iter()
                    .rev()
                    .take(MAX_PERSISTED_WATCHDOG_WOKEN_ENTRIES)
                    .collect()
            }
        };
        let _guard = watchdog_woken_persist_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let path = self.config.data_root.join(WATCHDOG_WOKEN_STATE_FILE);
        if let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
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
        let global_max = self.effective_max_concurrency().max(2);
        let global_free = global_max.saturating_sub(global_busy);
        let available_slots = global_free;
        let _ = (proj_cfg, project_busy);
        let scoped: HashMap<String, TaskSnapshot> = tasks
            .into_iter()
            .filter(|t| !t.snapshot.is_system_diagnostic())
            .map(|t| (t.snapshot.task_id.clone(), t.snapshot))
            .collect();
        ha_operators::dag_sched_op::diagnose_manager_scope(
            &scoped,
            &active_snapshot,
            &queued_snapshot,
            available_slots,
        )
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
            // Fast initial post-boot pass (3s settle): reconcile dead-process ghost states only.
            // Form-Driven Anti-Storm Law: NEVER run background `evaluate_project_automations()`
            // on a periodic timer; task creation & bug dispatch are strictly form/API-triggered.
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            if !rt.read_state().startup_inference_gate.paused {
                let _ = rt.inspect_task_anomalies();
            }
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
}
