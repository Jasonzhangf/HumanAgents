//! Owns runtime scope diagnostics and watchdog coordination for stalled work.
//! Startup diagnostics and the watchdog loop compose `anomaly_repair` and `stall_detect`.
//! Applies recovery through runtime lifecycle services; pure scope diagnosis stays
//! in `ha-operators`, separate from model turn execution.
use super::*;

mod anomaly_repair;
mod stall_detect;

const WATCHDOG_WOKEN_STATE_FILE: &str = "watchdog-woken-state.json";
const MAX_PERSISTED_WATCHDOG_WOKEN_ENTRIES: usize = 2_048;

impl KernelRuntime {
    pub(crate) fn load_watchdog_woken_state(data_root: &std::path::Path) -> HashMap<String, String> {
        let path = data_root.join(WATCHDOG_WOKEN_STATE_FILE);
        ha_store::read_json_document::<HashMap<String, String>>(&path)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(crate) fn persist_watchdog_woken_state(&self) {
        let snapshot: BTreeMap<String, String> = {
            let st = self.read_state();
            let persistent: Vec<(String, String)> = st
                .patrol_woken_parents
                .iter()
                .filter(|(key, _)| !key.starts_with("stall-restart-inflight:"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if persistent.len() <= MAX_PERSISTED_WATCHDOG_WOKEN_ENTRIES {
                persistent.into_iter().collect()
            } else {
                let mut pairs = persistent;
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                pairs
                    .into_iter()
                    .rev()
                    .take(MAX_PERSISTED_WATCHDOG_WOKEN_ENTRIES)
                    .collect()
            }
        };
        let path = self.config.data_root.join(WATCHDOG_WOKEN_STATE_FILE);
        if let Err(err) = ha_store::write_json_document(&path, &snapshot) {
            eprintln!(
                "[ha-runtime][watchdog] failed to persist watchdog woken state {}: {err}",
                path.display()
            );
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
        let proj_policy = ha_operators::fsm::evaluate_project_swarm_concurrency_policy(&proj_cfg);
        let project_worker_busy = tasks
            .iter()
            .filter(|t| {
                t.runtime_status == AgentRuntimeStatus::Busy
                    && !ha_operators::fsm::lookup_role_policy_for_key(
                        ha_operators::fsm::effective_runtime_slot(&t.snapshot),
                        t.snapshot.subagent_role,
                        t.snapshot.is_design_member(),
                    )
                    .is_control_plane_slot
            })
            .count();
        let _ignored = project_busy;
        let global_max = self.effective_max_concurrency().max(2);
        let global_free = global_max.saturating_sub(global_busy);
        let project_free = proj_policy
            .effective_worker_queue_cap
            .saturating_sub(project_worker_busy);
        let available_slots = global_free.min(project_free);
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
        let threshold_secs = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_SUBAGENT_STALL_SECS",
        );
        let human_wait_ceo_timeout_secs = ha_config::env_tuning_table::env_tuning_u64_or_default(
            "HA_HUMAN_WAIT_CEO_TIMEOUT_SECS",
        );
        let human_wait_ceo_second_timeout_secs =
            ha_config::env_tuning_table::env_tuning_u64_or_default(
                "HA_HUMAN_WAIT_CEO_SECOND_TIMEOUT_SECS",
            );
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            // Fast initial post-boot pass (3s settle): reconcile dead-process ghost states only.
            // Form-Driven Anti-Storm Law: NEVER run background `evaluate_project_automations()`
            // on a periodic timer; task creation & bug dispatch are strictly form/API-triggered.
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            if !rt.read_state().startup_inference_gate.paused {
                drop(rt.inspect_task_anomalies());
            }
            loop {
                let low_power = rt.power_mode_config().enabled;
                let (has_active, has_live_non_closed) = {
                    let st = rt.read_state();
                    let active = !st.active.is_empty();
                    let live = st.tasks.values().any(|t| {
                        !t.archived
                            && t.stage != Some(TaskStage::Closed)
                            && !t.status.is_terminal()
                    });
                    (active, live)
                };
                let wait_secs = if !has_active && !has_live_non_closed {
                    120
                } else if low_power && !has_active {
                    120
                } else {
                    30
                };
                tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
                let (has_active, has_live_non_closed) = {
                    let st = rt.read_state();
                    let active = !st.active.is_empty();
                    let live = st.tasks.values().any(|t| {
                        !t.archived
                            && t.stage != Some(TaskStage::Closed)
                            && !t.status.is_terminal()
                    });
                    (active, live)
                };
                if has_active {
                    drop(rt.detect_stalled_active_tasks(threshold_secs));
                }
                if has_active || has_live_non_closed {
                    drop(rt.detect_zombie_lifecycle_tasks_at_with_human_timeouts(
                        threshold_secs,
                        human_wait_ceo_timeout_secs,
                        human_wait_ceo_second_timeout_secs,
                        chrono::Utc::now(),
                    ));
                    drop(rt.inspect_task_anomalies());
                }
            }
        });
    }
}
