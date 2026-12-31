//! Thin delegating facade for scheduled Patrol Jobs (`patrol_jobs`).
//! Concrete implementation lives in `ha_plugins::patrol_jobs` (`DefaultPatrolPlugin`),
//! mounted onto `KernelRuntime` via `ha_plugins::install_default_plugins`.

use crate::KernelRuntime;
use ha_types::{
    KernelError, PatrolActionItem, PatrolCheckState, PatrolJob, PatrolSchedule,
    PatrolScheduleKind, TaskSnapshot,
};
use pipeline_runtime::operators::parse_gate;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

pub const BUILTIN_HOST_CLUSTER_HEALTH_SCRIPT: &str = "builtin:host-cluster-health";

#[derive(Debug, Clone)]
pub struct CreatePatrolJobParams {
    pub project_id: String,
    pub target_project_ids: Vec<String>,
    pub title: String,
    pub description: String,
    pub check_prompt: String,
    pub schedule: PatrolSchedule,
    pub script_command: Option<String>,
    pub script_timeout_secs: Option<u64>,
    pub active_sweep_every_n_rounds: Option<u32>,
    pub legacy_scope_triaged: Option<bool>,
    pub deliver_to_agent_key: Option<String>,
    pub runner_agent_key: Option<String>,
    pub created_by_agent: String,
    pub enabled: bool,
}

impl Default for CreatePatrolJobParams {
    fn default() -> Self {
        Self {
            project_id: ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string(),
            target_project_ids: Vec::new(),
            title: String::new(),
            description: String::new(),
            check_prompt: String::new(),
            schedule: PatrolSchedule {
                kind: PatrolScheduleKind::Interval,
                interval_minutes: Some(30),
                time_of_day: None,
                weekdays: Vec::new(),
                timezone: "Asia/Shanghai".to_string(),
            },
            script_command: None,
            script_timeout_secs: None,
            active_sweep_every_n_rounds: None,
            legacy_scope_triaged: None,
            deliver_to_agent_key: None,
            runner_agent_key: None,
            created_by_agent: ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct UpdatePatrolJobParams {
    pub target_project_ids: Option<Vec<String>>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub check_prompt: Option<String>,
    pub schedule: Option<PatrolSchedule>,
    pub script_command: Option<String>,
    pub script_timeout_secs: Option<u64>,
    pub active_sweep_every_n_rounds: Option<u32>,
    pub reclassify_as: Option<String>,
    pub deliver_to_agent_key: Option<String>,
    pub runner_agent_key: Option<String>,
    pub enabled: Option<bool>,
    pub check_state: Option<PatrolCheckState>,
    pub action_items: Option<Vec<PatrolActionItem>>,
    pub changed: Option<bool>,
    pub delta_summary: Option<String>,
    pub playbook_content: Option<String>,
}

/// Resolves the global singleton Patrol Agent (`global:patrol`).
/// Legacy `<projectId>:patrol` runner keys are normalized to `global:patrol`.
pub fn resolve_patrol_runner_from_args(
    _project_id: &str,
    runner_arg: Option<&str>,
    independent: Option<bool>,
) -> Option<String> {
    if let Some(raw) = parse_gate::first_non_empty(&[runner_arg.as_deref()]) {
        if ha_types::ConsoleAgentRole::from_agent_key(raw) == ha_types::ConsoleAgentRole::Patrol {
            return Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string());
        }
        return Some(raw.to_string());
    }
    if independent == Some(false) {
        return None;
    }
    Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string())
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatrolTriggerPayload {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub metrics: Option<Value>,
    #[serde(default)]
    pub dedup_key: Option<String>,
    #[serde(default)]
    pub cooldown_secs: Option<u64>,
}

fn patrol_plugin_missing_err() -> KernelError {
    KernelError::Invalid("patrol_jobs plugin is not loaded".into())
}

impl KernelRuntime {
    pub fn patrol_playbook_path(&self, project_id: &str, job_id: &str) -> PathBuf {
        self.patrol_plugin()
            .map(|p| p.patrol_playbook_path(self, project_id, job_id))
            .unwrap_or_else(|| self.config.data_root.join("patrol-playbooks").join(project_id).join(format!("{job_id}.md")))
    }

    pub fn read_patrol_playbook(&self, project_id: &str, job_id: &str) -> Option<String> {
        self.patrol_plugin()?
            .read_patrol_playbook(self, project_id, job_id)
    }

    pub fn write_patrol_playbook(
        &self,
        project_id: &str,
        job_id: &str,
        content: &str,
    ) -> Result<PathBuf, KernelError> {
        self.patrol_plugin()
            .ok_or_else(patrol_plugin_missing_err)?
            .write_patrol_playbook(self, project_id, job_id, content)
    }

    pub fn list_patrol_jobs(&self, project_id: Option<&str>) -> Vec<PatrolJob> {
        self.patrol_plugin()
            .map(|p| p.list_patrol_jobs(self, project_id))
            .unwrap_or_default()
    }

    pub fn get_patrol_job(&self, id: &str) -> Option<PatrolJob> {
        self.patrol_plugin()?.get_patrol_job(self, id)
    }

    pub fn create_patrol_job(&self, params: CreatePatrolJobParams) -> Result<PatrolJob, KernelError> {
        self.patrol_plugin()
            .ok_or_else(patrol_plugin_missing_err)?
            .create_patrol_job(self, params)
    }

    pub fn update_patrol_job(
        &self,
        id: &str,
        params: UpdatePatrolJobParams,
    ) -> Result<PatrolJob, KernelError> {
        self.patrol_plugin()
            .ok_or_else(patrol_plugin_missing_err)?
            .update_patrol_job(self, id, params)
    }

    pub fn reclassify_patrol_job(
        self: &Arc<Self>,
        id: &str,
        mode: &str,
        params: UpdatePatrolJobParams,
    ) -> Result<Value, KernelError> {
        self.patrol_plugin()
            .ok_or_else(patrol_plugin_missing_err)?
            .reclassify_patrol_job(self, id, mode, params)
    }

    pub fn delete_patrol_job(&self, id: &str) -> Result<bool, KernelError> {
        self.patrol_plugin()
            .ok_or_else(patrol_plugin_missing_err)?
            .delete_patrol_job(self, id)
    }

    pub fn run_builtin_host_cluster_health_probe(&self) -> (i32, String, String) {
        self.patrol_plugin()
            .map(|p| p.run_builtin_host_cluster_health_probe(self))
            .unwrap_or_else(|| (1, String::new(), "patrol_jobs plugin is not loaded".into()))
    }

    pub fn trigger_patrol_job(
        self: &Arc<Self>,
        id: &str,
        manual: bool,
    ) -> Result<Value, KernelError> {
        self.trigger_patrol_job_with_payload(id, manual, None)
    }

    pub async fn trigger_patrol_job_async(
        self: &Arc<Self>,
        id: &str,
        manual: bool,
    ) -> Result<Value, KernelError> {
        let plugin = self
            .patrol_plugin()
            .ok_or_else(patrol_plugin_missing_err)?;
        plugin.trigger_patrol_job_async(self, id, manual).await
    }

    pub fn trigger_patrol_job_with_payload(
        self: &Arc<Self>,
        id: &str,
        manual: bool,
        payload: Option<PatrolTriggerPayload>,
    ) -> Result<Value, KernelError> {
        let plugin = self
            .patrol_plugin()
            .ok_or_else(patrol_plugin_missing_err)?;
        plugin.trigger_patrol_job_with_payload(self, id, manual, payload)
    }

    pub(crate) fn on_patrol_task_turn_finalized(&self, snap: &TaskSnapshot) -> bool {
        self.patrol_plugin()
            .is_some_and(|p| p.on_patrol_task_turn_finalized(self, snap))
    }

    pub fn project_patrol_jobs_for_overview(&self, project_id: Option<&str>) -> Vec<Value> {
        self.patrol_plugin()
            .map(|p| p.project_patrol_jobs_for_overview(self, project_id))
            .unwrap_or_default()
    }

    pub fn receive_project_patrol_event(
        self: &Arc<Self>,
        project_id: &str,
        job_id: Option<&str>,
        payload: PatrolTriggerPayload,
    ) -> Result<Value, KernelError> {
        let plugin = self
            .patrol_plugin()
            .ok_or_else(patrol_plugin_missing_err)?;
        plugin.receive_project_patrol_event(self, project_id, job_id, payload)
    }

    pub fn enqueue_legacy_project_patrol_triage_for_ceo(self: &Arc<Self>) -> usize {
        self.patrol_plugin()
            .map(|p| p.enqueue_legacy_project_patrol_triage_for_ceo(self))
            .unwrap_or(0)
    }

    pub fn restore_and_spawn_patrol_jobs(self: &Arc<Self>) {
        if !self.is_boot_recovery_ready() {
            return;
        }
        if let Some(plugin) = self.patrol_plugin() {
            plugin.restore_and_spawn_patrol_jobs(self);
        }
    }
}

pub fn parse_schedule_from_json(args: &Value) -> Result<PatrolSchedule, String> {
    let kind_raw = args
        .get("scheduleKind")
        .or_else(|| args.get("schedule").and_then(|s| s.get("kind")))
        .and_then(|v| v.as_str())
        .unwrap_or("interval")
        .trim()
        .to_ascii_lowercase();
    let kind = ha_operators::runtime_policy_tables::parse_patrol_schedule_kind(&kind_raw);
    let interval_minutes = args
        .get("intervalMinutes")
        .or_else(|| args.get("schedule").and_then(|s| s.get("intervalMinutes")))
        .and_then(|v| v.as_u64());
    let time_of_day = args
        .get("timeOfDay")
        .or_else(|| args.get("schedule").and_then(|s| s.get("timeOfDay")))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let weekdays: Vec<u8> = args
        .get("weekdays")
        .or_else(|| args.get("schedule").and_then(|s| s.get("weekdays")))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_u64().and_then(|n| u8::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default();
    let timezone = args
        .get("timezone")
        .or_else(|| args.get("schedule").and_then(|s| s.get("timezone")))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Asia/Shanghai".to_string());

    Ok(PatrolSchedule {
        kind,
        interval_minutes: if kind == PatrolScheduleKind::Interval {
            Some(interval_minutes.unwrap_or(30))
        } else {
            None
        },
        time_of_day,
        weekdays,
        timezone,
    })
}
