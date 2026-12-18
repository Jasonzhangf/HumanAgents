use crate::CreateTrustLevel;
use crate::KernelRuntime;
use chrono::{DateTime, Utc};
use ha_operators::fsm::patrol_fsm_op::{
    classify_patrol_task_outcome, is_allowed_patrol_runner_role, is_patrol_task_active_status,
    is_patrol_task_live_running,
};
use ha_operators::fsm::{
    classify_patrol_overview_card, enabled_patrol_operations, evaluate_patrol_execution_track,
    evaluate_patrol_reclassify_mode, evaluate_patrol_run_finalization,
    evaluate_patrol_schedule_gate, evaluate_patrol_script_outcome, is_patrol_active_sweep_round,
    PatrolExecutionTrackDecision, PatrolExecutionTrackFacts, PatrolOverviewCardFacts,
    PatrolReclassifyAction, PatrolRunFinalizationFacts, PatrolRunOutcomeClass,
    PatrolScheduleGateDecision, PatrolScheduleGateFacts, PatrolScriptOutcomeDecision,
    PatrolScriptOutcomeFacts, PatrolStateView,
};
use ha_operators::patrol_op::{
    build_patrol_execution_directive_with_playbook, build_patrol_playbook_template,
    compute_next_run_at, default_deliver_to_agent, format_schedule_human, is_meaningful_delta_text,
    parse_patrol_script_output, stale_run_timeout_secs_for_schedule, validate_schedule,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    KernelError, PatrolActionItem, PatrolCheckState, PatrolCheckStatus, PatrolDeltaEntry,
    PatrolJob, PatrolSchedule, PatrolScheduleKind, TaskSnapshot,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

const MAX_PATROL_DELTA_LOG: usize = 30;
const DEFAULT_PATROL_SCRIPT_TIMEOUT_SECS: u64 = 120;
pub const BUILTIN_HOST_CLUSTER_HEALTH_SCRIPT: &str = "builtin:host-cluster-health";

fn sanitize_patrol_id_segment(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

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
    if let Some(raw) = runner_arg.map(str::trim).filter(|s| !s.is_empty()) {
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

fn normalize_target_project_ids(raw: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if !trimmed.is_empty()
            && !ha_types::is_global_project(trimmed)
            && !out.iter().any(|x| x == trimmed)
        {
            out.push(trimmed.to_string());
        }
    }
    out
}

impl KernelRuntime {
    fn patrol_jobs_file(&self) -> PathBuf {
        self.config.data_root.join("patrol-jobs.json")
    }

    pub fn patrol_playbook_path(&self, project_id: &str, job_id: &str) -> PathBuf {
        self.config
            .data_root
            .join("patrol")
            .join("playbooks")
            .join(sanitize_patrol_id_segment(project_id))
            .join(format!("{}.md", sanitize_patrol_id_segment(job_id)))
    }

    pub fn read_patrol_playbook(&self, project_id: &str, job_id: &str) -> Option<String> {
        let path = self.patrol_playbook_path(project_id, job_id);
        std::fs::read_to_string(path)
            .ok()
            .filter(|s| !s.trim().is_empty())
    }

    pub fn write_patrol_playbook(
        &self,
        project_id: &str,
        job_id: &str,
        content: &str,
    ) -> Result<PathBuf, KernelError> {
        let path = self.patrol_playbook_path(project_id, job_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, content)?;
        Ok(path)
    }

    fn ensure_patrol_playbook_initialized(&self, job: &PatrolJob) -> Option<String> {
        let path = self.patrol_playbook_path(&job.project_id, &job.id);
        if !path.is_file() {
            let tmpl = build_patrol_playbook_template(job);
            if self
                .write_patrol_playbook(&job.project_id, &job.id, &tmpl)
                .is_err()
            {
                return None;
            }
        }
        Some(path.display().to_string())
    }

    fn save_patrol_jobs(&self) {
        let mut jobs: Vec<PatrolJob> = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_jobs
            .values()
            .cloned()
            .collect();
        jobs.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        if let Err(e) = ha_store::write_json_document(&self.patrol_jobs_file(), &jobs) {
            eprintln!("[ha-runtime] save_patrol_jobs failed: {e}");
        }
    }

    pub fn list_patrol_jobs(&self, project_id: Option<&str>) -> Vec<PatrolJob> {
        let pid_filter = project_id.map(str::trim).filter(|s| !s.is_empty());
        let mut jobs: Vec<PatrolJob> = self
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_jobs
            .values()
            .filter(|j| match pid_filter {
                None => true,
                Some(pid) if ha_types::is_global_project(pid) => true,
                Some(pid) => {
                    j.project_id == pid || j.target_project_ids.iter().any(|t| t == pid)
                }
            })
            .cloned()
            .collect();
        jobs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        jobs
    }

    pub fn get_patrol_job(&self, id: &str) -> Option<PatrolJob> {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_jobs
            .get(id)
            .cloned()
    }

    pub fn create_patrol_job(
        &self,
        params: CreatePatrolJobParams,
    ) -> Result<PatrolJob, KernelError> {
        let title = params.title.trim().to_string();
        if title.is_empty() {
            return Err(KernelError::Invalid("巡检任务名称不能为空".into()));
        }
        let check_prompt = params.check_prompt.trim().to_string();
        if check_prompt.is_empty() {
            return Err(KernelError::Invalid(
                "巡检检查内容（checkPrompt）不能为空".into(),
            ));
        }
        let now = Utc::now();
        validate_schedule(&params.schedule, now).map_err(KernelError::Invalid)?;
        let project_id = if params.project_id.trim().is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
        } else {
            params.project_id.trim().to_string()
        };
        let target_project_ids = normalize_target_project_ids(params.target_project_ids);
        let default_delivery_pid = if !ha_types::is_global_project(&project_id) {
            project_id.as_str()
        } else if target_project_ids.len() == 1 {
            target_project_ids[0].as_str()
        } else {
            project_id.as_str()
        };
        let deliver_to = params
            .deliver_to_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| default_deliver_to_agent(default_delivery_pid));
        let description = if params.description.trim().is_empty() {
            format!(
                "{}（{}，发现问题投递给 {}）",
                title,
                format_schedule_human(&params.schedule),
                deliver_to
            )
        } else {
            params.description.trim().to_string()
        };
        let next_run_at = if params.enabled {
            Some(
                compute_next_run_at(&params.schedule, now)
                    .map_err(KernelError::Invalid)?
                    .to_rfc3339(),
            )
        } else {
            None
        };
        let now_str = now.to_rfc3339();
        let runner_agent_key = params
            .runner_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|rk| {
                if ha_types::ConsoleAgentRole::from_agent_key(rk)
                    == ha_types::ConsoleAgentRole::Patrol
                {
                    ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string()
                } else {
                    rk.to_string()
                }
            });
        if let Some(ref rk) = runner_agent_key {
            let role = ha_types::ConsoleAgentRole::from_agent_key(rk);
            if !is_allowed_patrol_runner_role(role) {
                return Err(KernelError::Invalid(format!(
                    "巡检执行体 runnerAgentKey 必须为全局 Patrol (global:patrol) 或 Explicit/CEO 角色，禁止使用：{rk}"
                )));
            }
        }
        let script_command = params
            .script_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let script_timeout_secs = params.script_timeout_secs.map(|s| s.clamp(5, 600));
        let active_sweep_every_n_rounds = params.active_sweep_every_n_rounds.map(|n| n.max(1));
        let legacy_scope_triaged = params
            .legacy_scope_triaged
            .unwrap_or_else(|| ha_types::is_global_project(&project_id));
        let inbox_address = ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string();
        let job_id = format!("pjob-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut job = PatrolJob {
            id: job_id,
            project_id,
            target_project_ids,
            title,
            description,
            check_prompt,
            schedule: params.schedule,
            script_command,
            script_timeout_secs,
            active_sweep_every_n_rounds,
            script_round_cursor: 0,
            project_sweep_cursor: 0,
            legacy_scope_triaged,
            inbox_address,
            deliver_to_agent_key: deliver_to,
            runner_agent_key,
            created_by_agent: params.created_by_agent,
            enabled: params.enabled,
            created_at: now_str.clone(),
            updated_at: now_str,
            next_run_at,
            last_run_at: None,
            last_status: None,
            last_summary: None,
            last_task_id: None,
            last_changed_at: None,
            last_delta: None,
            playbook_path: None,
            ephemeral_last_task_id: None,
            run_count: 0,
            check_state: None,
            action_items: Vec::new(),
            delta_log: Vec::new(),
        };
        if let Some(pb_path) = self.ensure_patrol_playbook_initialized(&job) {
            job.playbook_path = Some(pb_path);
        }
        self.state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_jobs
            .insert(job.id.clone(), job.clone());
        self.save_patrol_jobs();
        self.broadcast_update("patrol.jobs_updated", json!({ "jobId": job.id }));
        Ok(job)
    }

    pub fn update_patrol_job(
        &self,
        id: &str,
        params: UpdatePatrolJobParams,
    ) -> Result<PatrolJob, KernelError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let playbook_to_write = params
            .playbook_content
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let existing_proj = self
            .get_patrol_job(id)
            .map(|j| j.project_id)
            .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
        let written_playbook_path = if let Some(ref pb_content) = playbook_to_write {
            Some(
                self.write_patrol_playbook(&existing_proj, id, pb_content)?
                    .display()
                    .to_string(),
            )
        } else {
            None
        };
        let delta_summary_arg = params
            .delta_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let updated = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let job = st
                .patrol_jobs
                .get_mut(id)
                .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
            if let Some(targets) = params.target_project_ids {
                job.target_project_ids = normalize_target_project_ids(targets);
            }
            if let Some(t) = params
                .title
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                job.title = t;
            }
            if let Some(d) = params
                .description
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                job.description = d;
            }
            if let Some(c) = params
                .check_prompt
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                job.check_prompt = c;
            }
            if let Some(raw_cmd) = params.script_command {
                let trimmed = raw_cmd.trim();
                job.script_command = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
            }
            if let Some(timeout_s) = params.script_timeout_secs {
                job.script_timeout_secs = Some(timeout_s.clamp(5, 600));
            }
            if let Some(every_n) = params.active_sweep_every_n_rounds {
                job.active_sweep_every_n_rounds = Some(every_n.max(1));
            }
            if let Some(deliv) = params
                .deliver_to_agent_key
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                job.deliver_to_agent_key = deliv;
            }
            if let Some(runner) = params
                .runner_agent_key
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                let normalized_runner = if ha_types::ConsoleAgentRole::from_agent_key(&runner)
                    == ha_types::ConsoleAgentRole::Patrol
                {
                    ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string()
                } else {
                    runner
                };
                let role = ha_types::ConsoleAgentRole::from_agent_key(&normalized_runner);
                if !is_allowed_patrol_runner_role(role) {
                    return Err(KernelError::Invalid(format!(
                        "巡检执行体 runnerAgentKey 必须为全局 Patrol (global:patrol) 或 Explicit/CEO 角色，禁止使用：{normalized_runner}"
                    )));
                }
                job.runner_agent_key = Some(normalized_runner);
            }
            let mut recompute_next = false;
            if let Some(sched) = params.schedule {
                validate_schedule(&sched, now).map_err(KernelError::Invalid)?;
                job.schedule = sched;
                recompute_next = true;
            }
            if let Some(en) = params.enabled {
                if job.enabled != en {
                    job.enabled = en;
                    recompute_next = true;
                }
            }
            if recompute_next {
                job.next_run_at = if job.enabled {
                    Some(
                        compute_next_run_at(&job.schedule, now)
                            .map_err(KernelError::Invalid)?
                            .to_rfc3339(),
                    )
                } else {
                    None
                };
            }
            let mut cs_delta: Option<String> = None;
            let mut cs_alert = false;
            if let Some(mut cs) = params.check_state {
                if cs.updated_at.trim().is_empty() {
                    cs.updated_at = now_str.clone();
                }
                if is_meaningful_delta_text(&cs.last_delta) {
                    cs_delta = Some(cs.last_delta.trim().to_string());
                }
                cs_alert =
                    matches!(cs.status, PatrolCheckStatus::Degraded | PatrolCheckStatus::Blocked);
                job.check_state = Some(cs);
            }
            if let Some(items) = params.action_items {
                job.action_items = items;
            }
            if let Some(pb_path) = written_playbook_path {
                job.playbook_path = Some(pb_path);
            }
            if let Some(delta_txt) = delta_summary_arg.or(cs_delta) {
                job.last_delta = Some(delta_txt);
            } else if params.changed == Some(false) {
                job.last_delta = Some("无变化".into());
            }
            if params.changed == Some(true) || (params.changed.is_none() && cs_alert) {
                job.last_changed_at = Some(now_str.clone());
            }
            job.inbox_address = ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string();
            job.updated_at = now_str;
            job.clone()
        };
        self.save_patrol_jobs();
        self.broadcast_update("patrol.jobs_updated", json!({ "jobId": updated.id }));
        Ok(updated)
    }

    /// Reclassifies a legacy project-scoped `PatrolJob` per CEO triage (`PATROL_RECLASSIFY_MODE_TABLE`):
    /// - `project_timer`: converts into a project-level recurring timed task (`TimerScheduleRecord`) and deletes the `PatrolJob`.
    /// - `global_patrol`: adopts into `global` under `global:patrol`, preserving target project scope and playbook.
    pub fn reclassify_patrol_job(
        self: &Arc<Self>,
        id: &str,
        mode_raw: &str,
        mut params: UpdatePatrolJobParams,
    ) -> Result<Value, KernelError> {
        let action = evaluate_patrol_reclassify_mode(mode_raw).map_err(KernelError::Invalid)?;
        params.reclassify_as = None;
        let existing = self
            .get_patrol_job(id)
            .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;

        match action {
            PatrolReclassifyAction::ConvertToProjectRecurringTimer => {
                let target_pid = if !ha_types::is_global_project(&existing.project_id) {
                    existing.project_id.clone()
                } else if let Some(first_pid) = existing.target_project_ids.first() {
                    first_pid.clone()
                } else {
                    ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
                };
                let holder = params
                    .deliver_to_agent_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        let deliv = existing.deliver_to_agent_key.trim();
                        if !deliv.is_empty()
                            && !ha_types::is_global_singleton_role(
                                ha_types::ConsoleAgentRole::from_agent_key(deliv),
                            )
                        {
                            deliv.to_string()
                        } else {
                            default_deliver_to_agent(&target_pid)
                        }
                    });
                let schedule = params.schedule.unwrap_or_else(|| existing.schedule.clone());
                let title = params.title.or_else(|| Some(existing.title.clone()));
                let reason = params.check_prompt.unwrap_or_else(|| {
                    if existing.description.trim().is_empty() {
                        existing.check_prompt.clone()
                    } else {
                        format!("{}\n\n{}", existing.description, existing.check_prompt)
                    }
                });
                let timer = self.schedule_recurring_timer(
                    &holder,
                    Some(target_pid),
                    title,
                    &reason,
                    schedule,
                )?;
                let _ = self.delete_patrol_job(id)?;
                Ok(json!({
                    "ok": true,
                    "reclassifiedAs": "project_timer",
                    "deletedJobId": id,
                    "timer": timer,
                }))
            }
            PatrolReclassifyAction::AdoptIntoGlobalPatrol => {
                let old_pb = self.read_patrol_playbook(&existing.project_id, id);
                let new_pb_path = if let Some(ref pb) = old_pb {
                    self.write_patrol_playbook(ha_types::DEFAULT_GLOBAL_PROJECT_ID, id, pb)
                        .ok()
                        .map(|p| p.display().to_string())
                } else {
                    None
                };
                {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(job) = st.patrol_jobs.get_mut(id) {
                        let old_pid = job.project_id.clone();
                        if !ha_types::is_global_project(&old_pid)
                            && !job.target_project_ids.iter().any(|t| t == &old_pid)
                        {
                            job.target_project_ids.push(old_pid);
                        }
                        job.project_id = ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string();
                        job.inbox_address = ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string();
                        job.runner_agent_key =
                            Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string());
                        job.legacy_scope_triaged = true;
                        if let Some(pbp) = new_pb_path {
                            job.playbook_path = Some(pbp);
                        }
                    }
                }
                let updated = self.update_patrol_job(id, params)?;
                Ok(json!({
                    "ok": true,
                    "reclassifiedAs": "global_patrol",
                    "job": updated,
                }))
            }
        }
    }

    pub fn delete_patrol_job(&self, id: &str) -> Result<bool, KernelError> {
        let removed = self
            .state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .patrol_jobs
            .remove(id)
            .is_some();
        if !removed {
            return Err(KernelError::Invalid(format!("patrol job not found: {id}")));
        }
        self.save_patrol_jobs();
        self.broadcast_update("patrol.jobs_updated", json!({ "deletedJobId": id }));
        Ok(true)
    }

    /// Built-in zero-token consolidated host + ZTerm multi-server resource check
    /// (`scriptCommand = "builtin:host-cluster-health"`).
    pub fn run_builtin_host_cluster_health_probe(&self) -> (i32, String, String) {
        let (active_len, queue_len, cached_metrics) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            (st.active.len(), st.queue.len(), st.latest_system_metrics.clone())
        };
        let now_ms = crate::cluster::now_epoch_ms();
        let metrics = match cached_metrics {
            Some(m) if now_ms.saturating_sub(m.sampled_at_ms) <= 15_000 => m,
            _ => crate::system_metrics::collect_system_metrics_blocking(
                &self.config.data_root,
                active_len,
                queue_len,
            ),
        };
        let (local_node_id, total_peers, offline_peers) = {
            let cluster = self.read_cluster();
            let offline: Vec<String> = cluster
                .peers
                .values()
                .filter(|p| !p.online)
                .map(|p| p.node_id.clone())
                .collect();
            (
                cluster.local_node_id.clone(),
                cluster.peers.len(),
                offline,
            )
        };

        let mut alerts: Vec<String> = Vec::new();
        if metrics.cpu_usage_pct >= 92.0 {
            alerts.push(format!("CPU 占用过高 ({:.1}%)", metrics.cpu_usage_pct));
        }
        if metrics.memory_used_pct >= 92.0 {
            alerts.push(format!("内存占用过高 ({:.1}%)", metrics.memory_used_pct));
        }
        if metrics.disk.used_pct >= 92.0 {
            alerts.push(format!("磁盘空间越阈 ({:.1}%)", metrics.disk.used_pct));
        }
        if !offline_peers.is_empty() {
            alerts.push(format!("集群节点离线: {}", offline_peers.join(", ")));
        }

        let is_alert = !alerts.is_empty();
        let summary = if is_alert {
            format!("主机与多节点资源巡检异常：{}", alerts.join("；"))
        } else {
            format!(
                "主机与多节点资源正常（CPU {:.1}%，内存 {:.1}%，磁盘 {:.1}%，对等节点 {}/{} 在线）",
                metrics.cpu_usage_pct,
                metrics.memory_used_pct,
                metrics.disk.used_pct,
                total_peers.saturating_sub(offline_peers.len()),
                total_peers
            )
        };
        let payload = json!({
            "status": if is_alert { "alert" } else { "ok" },
            "severity": if is_alert { "P1" } else { "OK" },
            "summary": summary,
            "alerts": alerts,
            "nodeId": local_node_id,
            "cpuUsagePct": metrics.cpu_usage_pct,
            "memoryUsedPct": metrics.memory_used_pct,
            "diskUsedPct": metrics.disk.used_pct,
            "peerCount": total_peers,
            "offlinePeers": offline_peers,
        });
        (if is_alert { 1 } else { 0 }, payload.to_string(), String::new())
    }

    fn execute_patrol_script_blocking(
        &self,
        script_cmd: &str,
        timeout_secs: u64,
        cwd: Option<PathBuf>,
    ) -> (bool, Option<i32>, String, String) {
        let trimmed = script_cmd.trim();
        if trimmed == BUILTIN_HOST_CLUSTER_HEALTH_SCRIPT
            || trimmed == "builtin:global-resource-check"
        {
            let (code, out, err) = self.run_builtin_host_cluster_health_probe();
            return (false, Some(code), out, err);
        }
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(trimmed)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(dir) = cwd.filter(|d| d.is_dir()) {
            cmd.current_dir(dir);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return (false, Some(127), String::new(), e.to_string()),
        };
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs.clamp(5, 600));
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    return match child.wait_with_output() {
                        Ok(out) => (
                            false,
                            out.status.code(),
                            String::from_utf8_lossy(&out.stdout).into_owned(),
                            String::from_utf8_lossy(&out.stderr).into_owned(),
                        ),
                        Err(e) => (false, Some(1), String::new(), e.to_string()),
                    };
                }
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return (
                            true,
                            None,
                            String::new(),
                            format!("patrol script timed out after {timeout_secs}s"),
                        );
                    }
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(e) => return (false, Some(1), String::new(), e.to_string()),
            }
        }
    }

    async fn execute_patrol_script_async(
        self: &Arc<Self>,
        script_cmd: &str,
        timeout_secs: u64,
        cwd: Option<PathBuf>,
    ) -> (bool, Option<i32>, String, String) {
        let trimmed = script_cmd.trim().to_string();
        let bounded = timeout_secs.clamp(5, 600);
        if trimmed == BUILTIN_HOST_CLUSTER_HEALTH_SCRIPT
            || trimmed == "builtin:global-resource-check"
        {
            let rt = Arc::clone(self);
            return tokio::task::spawn_blocking(move || {
                let (code, out, err) = rt.run_builtin_host_cluster_health_probe();
                (false, Some(code), out, err)
            })
            .await
            .unwrap_or_else(|e| (false, Some(1), String::new(), e.to_string()));
        }
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(&trimmed)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = cwd.filter(|d| d.is_dir()) {
            cmd.current_dir(dir);
        }
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return (false, Some(127), String::new(), e.to_string()),
        };
        match tokio::time::timeout(
            std::time::Duration::from_secs(bounded),
            child.wait_with_output(),
        )
        .await
        {
            Ok(Ok(out)) => (
                false,
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ),
            Ok(Err(e)) => (false, Some(1), String::new(), e.to_string()),
            Err(_) => (
                true,
                None,
                String::new(),
                format!("patrol script timed out after {bounded}s"),
            ),
        }
    }

    fn resolve_patrol_sweep_targets(
        &self,
        job: &PatrolJob,
    ) -> Vec<(String, String, Option<String>)> {
        let mut known_projects: Vec<(String, String, Option<String>)> = Vec::new();
        {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            for ws in &st.workspaces.workspaces {
                for p in &ws.projects {
                    let cwd = if !p.cwd.trim().is_empty() {
                        Some(p.cwd.clone())
                    } else if !ws.cwd.trim().is_empty() {
                        Some(ws.cwd.clone())
                    } else {
                        None
                    };
                    known_projects.push((p.id.clone(), p.name.clone(), cwd));
                }
            }
        }
        if !job.target_project_ids.is_empty() {
            return job
                .target_project_ids
                .iter()
                .map(|pid| {
                    known_projects
                        .iter()
                        .find(|(id, _, _)| id == pid)
                        .cloned()
                        .unwrap_or_else(|| {
                            (pid.clone(), pid.clone(), self.find_project_cwd(pid))
                        })
                })
                .collect();
        }
        if !ha_types::is_global_project(&job.project_id) {
            return vec![known_projects
                .into_iter()
                .find(|(id, _, _)| id == &job.project_id)
                .unwrap_or_else(|| {
                    (
                        job.project_id.clone(),
                        job.project_id.clone(),
                        self.find_project_cwd(&job.project_id),
                    )
                })];
        }
        if known_projects.is_empty() {
            vec![(
                ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string(),
                "Global".to_string(),
                self.find_project_cwd(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
            )]
        } else {
            known_projects
        }
    }

    pub fn trigger_patrol_job(
        self: &Arc<Self>,
        id: &str,
        manual: bool,
    ) -> Result<Value, KernelError> {
        self.trigger_patrol_job_with_payload(id, manual, None)
    }

    /// Async entry point used by the 15s daemon scheduler and HTTP `patrol.trigger` route
    /// so Track-1 zero-token scripts execute asynchronously without blocking Tokio worker threads.
    pub async fn trigger_patrol_job_async(
        self: &Arc<Self>,
        id: &str,
        manual: bool,
    ) -> Result<Value, KernelError> {
        let maybe_script = self
            .get_patrol_job(id)
            .and_then(|j| {
                j.script_command
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .map(|cmd| (cmd, j.script_timeout_secs, j.project_id))
            });
        if let Some((script_cmd, timeout_opt, proj_id)) = maybe_script {
            let prechecked = self.precheck_patrol_gate_only(id, manual, false)?;
            if let Some(early_resp) = prechecked {
                return Ok(early_resp);
            }
            let cwd = self
                .find_project_cwd(&proj_id)
                .map(PathBuf::from);
            let script_result = self
                .execute_patrol_script_async(
                    &script_cmd,
                    timeout_opt.unwrap_or(DEFAULT_PATROL_SCRIPT_TIMEOUT_SECS),
                    cwd,
                )
                .await;
            return self.finish_patrol_trigger_after_optional_script(
                id,
                manual,
                None,
                Some((&script_cmd, script_result)),
            );
        }
        self.trigger_patrol_job_with_payload(id, manual, None)
    }

    fn find_active_patrol_task_for_job_in_state(
        st: &crate::RuntimeState,
        job: &PatrolJob,
    ) -> Option<String> {
        if let Some(tid) = job.last_task_id.as_deref() {
            if let Some(t) = st.tasks.get(tid) {
                if is_patrol_task_active_status(t.archived, t.stage, t.status) {
                    return Some(t.task_id.clone());
                }
            }
        }
        let job_marker = format!("(id={})", job.id);
        st.tasks.values().find_map(|t| {
            if is_patrol_task_active_status(t.archived, t.stage, t.status)
                && t.agent_key.as_deref() == Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY)
                && t.directive.contains(&job_marker)
            {
                Some(t.task_id.clone())
            } else {
                None
            }
        })
    }

    fn precheck_patrol_gate_only(
        &self,
        id: &str,
        manual: bool,
        is_external_event: bool,
    ) -> Result<Option<Value>, KernelError> {
        let now = Utc::now();
        let silence_key = format!("patrol-job:{id}");
        let silenced = if is_external_event && !manual {
            self.check_patrol_silence(&silence_key).is_some()
        } else {
            false
        };
        let (enabled, prev_active_tid, prev_last_run_at, prev_schedule) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let j = st
                .patrol_jobs
                .get(id)
                .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
            let open_tid = Self::find_active_patrol_task_for_job_in_state(&st, j);
            (
                j.enabled,
                open_tid,
                j.last_run_at.clone(),
                j.schedule.clone(),
            )
        };
        let previous_task_stale = if prev_active_tid.is_some() {
            let timeout_secs = stale_run_timeout_secs_for_schedule(&prev_schedule);
            prev_last_run_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| (now - dt.with_timezone(&Utc)).num_seconds() >= timeout_secs)
                .unwrap_or(true)
        } else {
            false
        };
        let gate_decision = evaluate_patrol_schedule_gate(PatrolScheduleGateFacts {
            enabled,
            manual,
            is_external_event,
            silenced,
            previous_task_active: prev_active_tid.is_some(),
            previous_task_stale,
        });
        match gate_decision {
            PatrolScheduleGateDecision::SkipDisabled => Ok(Some(json!({
                "ok": true,
                "skipped": true,
                "reason": "patrol_disabled",
                "job": self.get_patrol_job(id),
            }))),
            PatrolScheduleGateDecision::SkipSilenced => {
                let retry_after = self.check_patrol_silence(&silence_key);
                Ok(Some(json!({
                    "ok": true,
                    "suppressed": true,
                    "reason": "patrol_silence_window_active",
                    "retryAfterSecs": retry_after,
                    "job": self.get_patrol_job(id),
                })))
            }
            PatrolScheduleGateDecision::SkipAlreadyRunning => {
                let active_tid = prev_active_tid.unwrap_or_default();
                {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(j) = st.patrol_jobs.get_mut(id) {
                        j.last_summary = Some(format!(
                            "上一轮巡检仍在执行（{active_tid}），本轮跳过重复触发"
                        ));
                        if j.enabled {
                            if let Ok(next) = compute_next_run_at(&j.schedule, now) {
                                j.next_run_at = Some(next.to_rfc3339());
                            }
                        }
                        j.updated_at = now.to_rfc3339();
                    }
                }
                self.save_patrol_jobs();
                Ok(Some(json!({
                    "ok": true,
                    "skipped": true,
                    "reason": "previous_patrol_still_running",
                    "activeTaskId": active_tid,
                    "job": self.get_patrol_job(id),
                })))
            }
            PatrolScheduleGateDecision::RecoverStaleAndRun => {
                if let Some(ref stale_tid) = prev_active_tid {
                    let _ = self.remove_task_entry(stale_tid);
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(j) = st.patrol_jobs.get_mut(id) {
                        j.delta_log.push(PatrolDeltaEntry {
                            checked_at: now.to_rfc3339(),
                            changed: true,
                            outcome: "failed".into(),
                            delta_summary: format!(
                                "上一轮巡检超时卡死（{stale_tid}），已自动回收并重开本轮"
                            ),
                            memory_written: false,
                            action_item_count: j.action_items.len(),
                            task_id: Some(stale_tid.clone()),
                        });
                        if j.delta_log.len() > MAX_PATROL_DELTA_LOG {
                            let excess = j.delta_log.len() - MAX_PATROL_DELTA_LOG;
                            j.delta_log.drain(0..excess);
                        }
                    }
                }
                Ok(None)
            }
            PatrolScheduleGateDecision::RunNow => Ok(None),
        }
    }

    pub fn trigger_patrol_job_with_payload(
        self: &Arc<Self>,
        id: &str,
        manual: bool,
        payload: Option<PatrolTriggerPayload>,
    ) -> Result<Value, KernelError> {
        let is_external_event = payload.is_some();
        if let Some(early_resp) = self.precheck_patrol_gate_only(id, manual, is_external_event)? {
            return Ok(early_resp);
        }
        let maybe_script = if payload.is_none() {
            self.get_patrol_job(id).and_then(|j| {
                j.script_command
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .map(|cmd| (cmd, j.script_timeout_secs, j.project_id))
            })
        } else {
            None
        };
        if let Some((script_cmd, timeout_opt, proj_id)) = maybe_script {
            let cwd = self.find_project_cwd(&proj_id).map(PathBuf::from);
            let script_res = self.execute_patrol_script_blocking(
                &script_cmd,
                timeout_opt.unwrap_or(DEFAULT_PATROL_SCRIPT_TIMEOUT_SECS),
                cwd,
            );
            return self.finish_patrol_trigger_after_optional_script(
                id,
                manual,
                payload,
                Some((&script_cmd, script_res)),
            );
        }
        self.finish_patrol_trigger_after_optional_script(id, manual, payload, None)
    }

    fn finish_patrol_trigger_after_optional_script(
        self: &Arc<Self>,
        id: &str,
        manual: bool,
        mut payload: Option<PatrolTriggerPayload>,
        precomputed_script: Option<(&str, (bool, Option<i32>, String, String))>,
    ) -> Result<Value, KernelError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let is_external_event = payload.is_some();
        let silence_key = format!("patrol-job:{id}");

        let (prev_ephemeral_tid, round_cursor, every_n_opt, has_script_command) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let j = st
                .patrol_jobs
                .get(id)
                .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
            (
                j.ephemeral_last_task_id.clone(),
                j.script_round_cursor,
                j.active_sweep_every_n_rounds,
                j.script_command
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
            )
        };

        let track = evaluate_patrol_execution_track(PatrolExecutionTrackFacts {
            is_external_alert: is_external_event,
            manual,
            has_script_command,
            is_active_sweep_round: is_patrol_active_sweep_round(round_cursor, every_n_opt),
        });

        let mut script_context_block: Option<String> = None;
        if let Some((script_cmd, (timed_out, exit_code, stdout, stderr))) = precomputed_script {
            let parsed = parse_patrol_script_output(exit_code, &stdout, &stderr);
            let outcome_decision = evaluate_patrol_script_outcome(PatrolScriptOutcomeFacts {
                timed_out,
                exit_ok: exit_code == Some(0),
                reported_alert_status: parsed.reported_alert_status,
            });
            match (track, outcome_decision) {
                (
                    PatrolExecutionTrackDecision::RunScriptSentinelZeroToken,
                    PatrolScriptOutcomeDecision::RecordSilentHealthyZeroToken,
                ) => {
                    // Zero-token fast path: record healthy check state silently without spawning any LLM task!
                    let updated_job = {
                        let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                        let j = st.patrol_jobs.get_mut(id).ok_or_else(|| {
                            KernelError::Invalid(format!("patrol job not found: {id}"))
                        })?;
                        j.last_run_at = Some(now_str.clone());
                        j.run_count = j.run_count.saturating_add(1);
                        j.script_round_cursor = j.script_round_cursor.saturating_add(1);
                        j.last_status = Some("ok".into());
                        j.last_summary = Some(format!("[脚本直跑·零Token] {}", parsed.summary));
                        j.last_delta = Some("无变化".into());
                        j.check_state = Some(PatrolCheckState {
                            status: PatrolCheckStatus::Ok,
                            state_summary: parsed.summary.clone(),
                            last_delta: "无变化".into(),
                            next_check_focus: format!("继续执行聚合脚本 `{script_cmd}` 例行检测"),
                            updated_at: now_str.clone(),
                        });
                        if j.enabled {
                            if let Ok(next) = compute_next_run_at(&j.schedule, now) {
                                j.next_run_at = Some(next.to_rfc3339());
                            }
                        }
                        j.updated_at = now_str;
                        j.clone()
                    };
                    self.save_patrol_jobs();
                    self.broadcast_update(
                        "patrol.jobs_updated",
                        json!({ "jobId": id, "zeroTokenScript": true }),
                    );
                    return Ok(json!({
                        "ok": true,
                        "zeroTokenScript": true,
                        "status": "ok",
                        "summary": parsed.summary,
                        "job": updated_job,
                    }));
                }
                (
                    _,
                    PatrolScriptOutcomeDecision::EscalateToGlobalPatrol {
                        default_severity,
                        reason_tag,
                    },
                ) => {
                    let sev = parsed
                        .severity
                        .unwrap_or_else(|| default_severity.to_string());
                    payload = Some(PatrolTriggerPayload {
                        source: Some(format!("patrol-script:{reason_tag}")),
                        severity: Some(sev),
                        summary: Some(parsed.summary),
                        metrics: Some(parsed.metrics),
                        dedup_key: Some(id.to_string()),
                        cooldown_secs: None,
                    });
                }
                (
                    PatrolExecutionTrackDecision::RunScriptThenWakeGlobalPatrolSweep,
                    PatrolScriptOutcomeDecision::RecordSilentHealthyZeroToken,
                ) => {
                    let pretty = serde_json::to_string_pretty(&parsed.metrics)
                        .unwrap_or_else(|_| parsed.metrics.to_string());
                    script_context_block = Some(format!(
                        "[低频主动兜底巡检 · 聚合脚本最新正常快照]\n- 脚本：`{script_cmd}`\n- 摘要：{}\n```json\n{pretty}\n```",
                        parsed.summary
                    ));
                }
                _ => {}
            }
        }

        // Only external-event wakeups extend the event silence window; normal periodic ticks stay on schedule.
        if is_external_event && !manual {
            let _ = self.silence_patrol_source(
                &silence_key,
                crate::patrol_pool::DEFAULT_PATROL_SILENCE_SECS,
                "auto_post_wakeup_silence_external_event",
                "patrol-trigger-guard",
                false,
            );
        }

        // Prune previous ephemeral no-change patrol task so periodic runs stay O(1) on disk.
        if let Some(ref old_ephemeral_tid) = prev_ephemeral_tid {
            let _ = self.remove_task_entry(old_ephemeral_tid);
        }

        let job = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let j = st
                .patrol_jobs
                .get_mut(id)
                .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
            j.last_run_at = Some(now_str.clone());
            j.run_count = j.run_count.saturating_add(1);
            j.script_round_cursor = j.script_round_cursor.saturating_add(1);
            j.last_status = Some("running".into());
            j.last_summary = Some(if payload.is_some() {
                "脚本/事件异常触发全局巡检诊断中…".into()
            } else if manual {
                "手动触发全局巡检中…".into()
            } else {
                "定时主动巡检逐项目推进中…".into()
            });
            j.ephemeral_last_task_id = None;
            if j.enabled {
                if let Ok(next) = compute_next_run_at(&j.schedule, now) {
                    j.next_run_at = Some(next.to_rfc3339());
                }
            }
            j.updated_at = now_str;
            j.clone()
        };

        let mut job_with_pb = job.clone();
        if job_with_pb
            .playbook_path
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            if let Some(pb) = self.ensure_patrol_playbook_initialized(&job_with_pb) {
                job_with_pb.playbook_path = Some(pb.clone());
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                if let Some(j) = st.patrol_jobs.get_mut(id) {
                    j.playbook_path = Some(pb);
                }
            }
        }
        let playbook_content =
            self.read_patrol_playbook(&job_with_pb.project_id, &job_with_pb.id);

        let executor_agent = job_with_pb
            .runner_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|rk| {
                if ha_types::ConsoleAgentRole::from_agent_key(rk)
                    == ha_types::ConsoleAgentRole::Patrol
                {
                    ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string()
                } else {
                    rk.to_string()
                }
            })
            .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string());

        let (patrol_provider, patrol_model) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let cfg = st.subagent_defaults.get("patrol");
            (
                cfg.and_then(|c| c.provider.clone())
                    .filter(|s| !s.trim().is_empty()),
                cfg.and_then(|c| c.model.clone())
                    .filter(|s| !s.trim().is_empty()),
            )
        };

        // Determine per-project targets:
        // - Alert payload triggers 1 focused diagnostic task on `job_with_pb.project_id` (or single target project).
        // - Active sweep iterates project-by-project, enqueueing 1 task per target project onto `global:patrol`
        //   (throttled to `<= 2` background concurrency slots by `BACKGROUND_MAINTENANCE_CONCURRENCY_TABLE`).
        let sweep_targets: Vec<(String, String, Option<String>)> = if payload.is_some() {
            let pid = if !ha_types::is_global_project(&job_with_pb.project_id) {
                job_with_pb.project_id.clone()
            } else if job_with_pb.target_project_ids.len() == 1 {
                job_with_pb.target_project_ids[0].clone()
            } else {
                job_with_pb.project_id.clone()
            };
            vec![(pid.clone(), pid.clone(), self.find_project_cwd(&pid))]
        } else {
            self.resolve_patrol_sweep_targets(&job_with_pb)
        };

        let multi_project_sweep = sweep_targets.len() > 1;
        let mut created_task_ids: Vec<String> = Vec::new();

        for (target_pid, target_pname, target_cwd) in sweep_targets {
            let mut scoped_job = job_with_pb.clone();
            scoped_job.project_id = target_pid.clone();
            if ha_types::is_global_project(&job_with_pb.project_id)
                && !ha_types::is_global_project(&target_pid)
                && job_with_pb.deliver_to_agent_key == ha_types::DEFAULT_CEO_AGENT_KEY
            {
                scoped_job.deliver_to_agent_key = default_deliver_to_agent(&target_pid);
            }
            let mut directive = build_patrol_execution_directive_with_playbook(
                &scoped_job,
                playbook_content.as_deref(),
            );
            if let Some(ref script_ctx) = script_context_block {
                directive = format!("{script_ctx}\n\n---\n\n{directive}");
            }
            let mut task_title = if multi_project_sweep {
                format!("[巡检 · {target_pname}] {}", job_with_pb.title)
            } else {
                format!("[巡检] {}", job_with_pb.title)
            };
            if let Some(ref p) = payload {
                let sev = p
                    .severity
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_uppercase())
                    .unwrap_or_else(|| "P1".to_string());
                let src = p
                    .source
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("sentinel-script");
                let sum = p
                    .summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("监控脚本检测到异常越阈");
                let metrics_block = p
                    .metrics
                    .as_ref()
                    .map(|m| serde_json::to_string_pretty(m).unwrap_or_else(|_| m.to_string()))
                    .unwrap_or_else(|| "{}".to_string());
                task_title = format!("[巡检告警 · {sev}] {}", job_with_pb.title);
                let ceo_key = ha_types::DEFAULT_CEO_AGENT_KEY;
                directive = format!(
                    "[外部/聚合脚本实时告警 Trigger]\n- 来源：{src}\n- 严重级别：{sev}\n- 告警摘要：{sum}\n- 现场指标快照：\n```json\n{metrics_block}\n```\n\n请立即按以下闭环执行：\n1. 聚焦当次告警与历史基线差异：核实当前真实状态与根因，明确对比之前是否新增/恶化/变化；系统资源危机在安全护栏内优先可逆止血；\n2. 严禁停留在观察，必须落实 Action Item：更新 `patrol.update(changed=true, checkState, actionItems)` 记录并在需要工程修复时查重 `bug.search` → 登记 Bug 交对应项目交互 Agent（同项目禁建内部合成 Ticket）；\n3. 若为 P0/局势升级或跨项目全局资源危机，立即通过 `comm.send` / `ask.agent` 升级给全局 CEO（`{ceo_key}`）；\n4. 若现场现象、阈值或情况发生变化，必须在本轮自更新 `patrol.update` 软规则/Playbook 并写入增量记忆。\n\n---\n\n{directive}"
                );
            }

            let created = self.create_task(
                TaskCreateInput {
                    title: task_title,
                    directive,
                    workspace_cwd: target_cwd,
                    project_id: Some(target_pid),
                    agent_key: Some(executor_agent.clone()),
                    initial_owner: Some(executor_agent.clone()),
                    creator_id: Some(scoped_job.deliver_to_agent_key),
                    provider_id: patrol_provider.clone(),
                    model_override: patrol_model.clone(),
                    task_kind: Some(ha_types::TaskKind::Search),
                    ..TaskCreateInput::default()
                },
                true,
                CreateTrustLevel::Internal,
            )?;
            created_task_ids.push(created.snapshot.task_id);
        }

        let last_tid = created_task_ids.last().cloned().unwrap_or_default();
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(j) = st.patrol_jobs.get_mut(id) {
                j.last_task_id = Some(last_tid.clone());
                j.project_sweep_cursor = j.project_sweep_cursor.saturating_add(created_task_ids.len());
                j.updated_at = Utc::now().to_rfc3339();
            }
        }
        self.save_patrol_jobs();
        self.broadcast_update(
            "patrol.jobs_updated",
            json!({ "jobId": id, "taskId": last_tid, "taskIds": created_task_ids }),
        );
        Ok(json!({
            "ok": true,
            "job": self.get_patrol_job(id),
            "taskId": last_tid,
            "taskIds": created_task_ids,
        }))
    }

    /// Synchronizes a completed/terminated patrol task back into its owning `PatrolJob`,
    /// records compact incremental `delta_log`, commits change-only stream memory, and marks
    /// unchanged runs for O(1) ephemeral cleanup. Returns `true` if `snap` belongs to a `PatrolJob`.
    pub(crate) fn on_patrol_task_turn_finalized(&self, snap: &TaskSnapshot) -> bool {
        let matching_job_id = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.patrol_jobs
                .values()
                .find(|j| {
                    j.last_task_id.as_deref() == Some(snap.task_id.as_str())
                        || (snap.agent_key.as_deref()
                            == Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY)
                            && snap.directive.contains(&format!("(id={})", j.id)))
                })
                .map(|j| j.id.clone())
        };
        let Some(job_id) = matching_job_id else {
            return false;
        };

        let outcome = classify_patrol_task_outcome(snap.stage, snap.status);

        let journal_path = self.store.journal_path(&snap.task_id);
        let memory_already_committed =
            self.store
                .replay_fold(&journal_path, false, |seen, entry| {
                    if entry.kind == "tool.call"
                        && entry.data.get("name").and_then(Value::as_str)
                            == Some("memory.commit_default")
                    {
                        *seen = true;
                    }
                });

        let now_str = Utc::now().to_rfc3339();
        let raw_task_summary = snap
            .checkpoint
            .as_ref()
            .map(|c| c.summary.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                snap.error
                    .as_ref()
                    .map(|e| e.message.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "巡检轮次结束".to_string());

        enum FinalizeAction {
            Updated {
                job: PatrolJob,
                old_ephemeral_to_prune: Option<String>,
                auto_memory: Option<(String, String, String)>,
            },
            NonTerminal,
        }

        let action = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let still_has_other_running = st.tasks.values().any(|t| {
                t.task_id != snap.task_id
                    && is_patrol_task_active_status(t.archived, t.stage, t.status)
                    && t.agent_key.as_deref() == Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY)
                    && t.directive.contains(&format!("(id={job_id})"))
            });
            let Some(job) = st.patrol_jobs.get_mut(&job_id) else {
                return true;
            };
            let run_start = job.last_run_at.as_deref().unwrap_or("");
            let changed_during_run = job
                .last_changed_at
                .as_deref()
                .is_some_and(|c| !run_start.is_empty() && c >= run_start);
            let cs_changed_during_run = job.check_state.as_ref().is_some_and(|cs| {
                !run_start.is_empty()
                    && cs.updated_at.as_str() >= run_start
                    && is_meaningful_delta_text(&cs.last_delta)
            });
            let is_degraded = job.check_state.as_ref().is_some_and(|cs| {
                matches!(
                    cs.status,
                    PatrolCheckStatus::Degraded | PatrolCheckStatus::Blocked
                )
            });
            let has_change = changed_during_run || cs_changed_during_run;

            let plan = evaluate_patrol_run_finalization(PatrolRunFinalizationFacts {
                outcome,
                has_change,
                is_degraded,
                memory_already_committed,
            });

            if matches!(outcome, PatrolRunOutcomeClass::NonTerminal) {
                job.last_status = Some(plan.next_last_status.to_string());
                job.updated_at = now_str.clone();
                FinalizeAction::NonTerminal
            } else {
                let delta_summary = if plan.changed {
                    job.last_delta
                        .as_deref()
                        .filter(|s| is_meaningful_delta_text(s))
                        .map(ToString::to_string)
                        .or_else(|| {
                            job.check_state
                                .as_ref()
                                .map(|cs| cs.last_delta.trim().to_string())
                                .filter(|s| is_meaningful_delta_text(s))
                        })
                        .unwrap_or_else(|| raw_task_summary.clone())
                } else {
                    "无变化".to_string()
                };

                job.last_status = Some(if still_has_other_running {
                    "running".to_string()
                } else {
                    plan.next_last_status.to_string()
                });
                job.last_summary = Some(if plan.changed {
                    delta_summary.clone()
                } else {
                    "无变化（已更新检查状态）".to_string()
                });
                job.last_delta = Some(delta_summary.clone());
                if plan.changed && !changed_during_run {
                    job.last_changed_at = Some(now_str.clone());
                }
                job.delta_log.push(PatrolDeltaEntry {
                    checked_at: now_str.clone(),
                    changed: plan.changed,
                    outcome: plan.next_last_status.to_string(),
                    delta_summary: delta_summary.clone(),
                    memory_written: plan.auto_commit_delta_memory || memory_already_committed,
                    action_item_count: job.action_items.len(),
                    task_id: plan.retain_task_evidence.then(|| snap.task_id.clone()),
                });
                if job.delta_log.len() > MAX_PATROL_DELTA_LOG {
                    let excess = job.delta_log.len() - MAX_PATROL_DELTA_LOG;
                    job.delta_log.drain(0..excess);
                }

                let mut old_ephemeral_to_prune = None;
                if !plan.retain_task_evidence {
                    if let Some(prev_e) = job.ephemeral_last_task_id.take() {
                        if prev_e != snap.task_id {
                            old_ephemeral_to_prune = Some(prev_e);
                        }
                    }
                    job.ephemeral_last_task_id = Some(snap.task_id.clone());
                }
                job.updated_at = now_str.clone();

                let target_mem_pid = snap
                    .project_id
                    .clone()
                    .unwrap_or_else(|| job.project_id.clone());
                let auto_memory = if plan.auto_commit_delta_memory {
                    Some((
                        target_mem_pid,
                        format!("[巡检增量] {}", job.title),
                        format!(
                            "结果：{}\n增量摘要：{}\n检查说明：{}",
                            plan.next_last_status, delta_summary, raw_task_summary
                        ),
                    ))
                } else {
                    None
                };

                FinalizeAction::Updated {
                    job: job.clone(),
                    old_ephemeral_to_prune,
                    auto_memory,
                }
            }
        };

        match action {
            FinalizeAction::NonTerminal => {}
            FinalizeAction::Updated {
                job,
                old_ephemeral_to_prune,
                auto_memory,
            } => {
                if let Some((pid, title, body)) = auto_memory {
                    self.record_checkpoint_to_stream_memory(
                        &pid,
                        &snap.task_id,
                        &format!("patrol-delta-{}-{}", job.id, snap.task_id),
                        &title,
                        &body,
                    );
                }
                if let Some(old_tid) = old_ephemeral_to_prune {
                    let _ = self.remove_task_entry(&old_tid);
                }
                self.save_patrol_jobs();
                self.broadcast_update(
                    "patrol.jobs_updated",
                    json!({ "jobId": job.id, "taskId": snap.task_id }),
                );
            }
        }
        true
    }

    /// Builds enriched Patrol Job cards for Project Overview, CEO Global Overview,
    /// `/api/dashboard`, and `/api/ops?q=patrol.jobs`.
    pub fn project_patrol_jobs_for_overview(&self, project_id: Option<&str>) -> Vec<Value> {
        let now_epoch = Utc::now().timestamp();
        let jobs = self.list_patrol_jobs(project_id);
        let (active_ids, proj_names) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let mut names = std::collections::HashMap::<String, String>::new();
            for ws in &st.workspaces.workspaces {
                for p in &ws.projects {
                    names.insert(p.id.clone(), p.name.clone());
                }
            }
            (st.active.clone(), names)
        };

        let mut cards: Vec<(u8, String, Value)> = jobs
            .into_iter()
            .map(|job| {
                let is_live_running = job
                    .last_task_id
                    .as_deref()
                    .is_some_and(|tid| active_ids.contains(tid))
                    || job.last_status.as_deref() == Some("running")
                        && job.last_task_id.as_deref().is_some_and(|tid| {
                            self.state
                                .read()
                                .unwrap_or_else(|e| e.into_inner())
                                .tasks
                                .get(tid)
                                .is_some_and(|t| {
                                    is_patrol_task_live_running(t.archived, t.stage, t.status)
                                })
                        });
                let check_status_alert = job.check_state.as_ref().is_some_and(|cs| {
                    matches!(
                        cs.status,
                        PatrolCheckStatus::Degraded | PatrolCheckStatus::Blocked
                    )
                });
                let last_status_failed = matches!(
                    job.last_status.as_deref(),
                    Some("failed") | Some("degraded")
                );
                let has_recent_change = job.last_status.as_deref() == Some("changed")
                    || job.delta_log.last().is_some_and(|d| d.changed);
                let open_action_item_count = job
                    .action_items
                    .iter()
                    .filter(|a| !a.status.eq_ignore_ascii_case("verified_closed"))
                    .count();
                let projection = classify_patrol_overview_card(PatrolOverviewCardFacts {
                    enabled: job.enabled,
                    is_live_running,
                    check_status_alert,
                    last_status_failed,
                    has_recent_change,
                    has_open_action_items: open_action_item_count > 0,
                });
                let project_name = if !ha_types::is_global_project(&job.project_id) {
                    proj_names
                        .get(&job.project_id)
                        .cloned()
                        .unwrap_or_else(|| job.project_id.clone())
                } else if job.target_project_ids.len() == 1 {
                    let only_pid = &job.target_project_ids[0];
                    proj_names
                        .get(only_pid)
                        .cloned()
                        .unwrap_or_else(|| only_pid.clone())
                } else {
                    "全局 (CEO)".to_string()
                };
                let playbook_path = job
                    .playbook_path
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        self.patrol_playbook_path(&job.project_id, &job.id)
                            .display()
                            .to_string()
                    });
                let playbook_content = self
                    .read_patrol_playbook(&job.project_id, &job.id)
                    .unwrap_or_else(|| build_patrol_playbook_template(&job));
                let ops = enabled_patrol_operations(
                    &PatrolStateView {
                        enabled: job.enabled,
                        silenced_until_epoch: None,
                    },
                    now_epoch,
                );
                let schedule_human = format_schedule_human(&job.schedule);
                let updated_at = job.updated_at.clone();
                let mut val = serde_json::to_value(&job).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("projectName".into(), json!(project_name));
                    obj.insert("scheduleHuman".into(), json!(schedule_human));
                    obj.insert("isLiveRunning".into(), json!(is_live_running));
                    obj.insert("runtimeState".into(), json!(projection.runtime_state));
                    obj.insert("runtimeLabel".into(), json!(projection.runtime_label));
                    obj.insert("tone".into(), json!(projection.tone));
                    obj.insert("attentionRank".into(), json!(projection.attention_rank));
                    obj.insert(
                        "highlightInGlobal".into(),
                        json!(projection.highlight_in_global),
                    );
                    obj.insert("openActionItemCount".into(), json!(open_action_item_count));
                    obj.insert("playbookPath".into(), json!(playbook_path));
                    obj.insert("playbookContent".into(), json!(playbook_content));
                    obj.insert("availableOperations".into(), json!(ops));
                }
                (projection.attention_rank, updated_at, val)
            })
            .collect();
        cards.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        cards.into_iter().map(|(_, _, v)| v).collect()
    }

    /// Global patrol receiving endpoint (`POST /api/patrol/{project_id}/receive`).
    /// Routes any incoming external webhook or consolidated script anomaly trigger to `global:patrol`:
    /// triggers the matching `jobId` (or matching project/global patrol job), or wakes `global:patrol` directly.
    pub fn receive_project_patrol_event(
        self: &Arc<Self>,
        project_id: &str,
        job_id: Option<&str>,
        payload: PatrolTriggerPayload,
    ) -> Result<Value, KernelError> {
        let pid = if project_id.trim().is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            project_id.trim()
        };
        let target_job_id = job_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|jid| self.get_patrol_job(jid).is_some())
            .map(ToString::to_string)
            .or_else(|| {
                let jobs = self.list_patrol_jobs(Some(pid));
                jobs.iter()
                    .find(|j| {
                        j.enabled
                            && (j.project_id == pid
                                || j.target_project_ids.iter().any(|t| t == pid))
                    })
                    .or_else(|| {
                        jobs.iter().find(|j| {
                            j.project_id == pid || j.target_project_ids.iter().any(|t| t == pid)
                        })
                    })
                    .map(|j| j.id.clone())
            });
        if let Some(jid) = target_job_id {
            return self.trigger_patrol_job_with_payload(&jid, false, Some(payload));
        }
        let patrol_agent = ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string();
        let summary = payload
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("外部/聚合脚本巡检事件触发");
        let source = payload
            .source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("external-script");
        let severity = payload
            .severity
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("p2");
        let metrics_str = payload
            .metrics
            .as_ref()
            .and_then(|v| serde_json::to_string_pretty(v).ok())
            .unwrap_or_else(|| "{}".to_string());
        let directive = format!(
            "[全局巡检接收入口触发] 作用域项目：{pid}\n固定接收地址：{patrol_agent}（/api/patrol/{pid}/receive）\n来源：{source} | 级别：{severity}\n摘要：{summary}\n指标快照：\n```json\n{metrics_str}\n```\n\n请核查现场状态并按三表（目标表 / 检查状态更新表 / Action Item 表）推进处置；同项目问题登记 Bug 投递对应项目交互 Agent，跨项目或全局资源问题升级给 `global:ceo`。"
        );
        let created = self.create_task(
            TaskCreateInput {
                title: format!("[巡检接收] {summary}"),
                directive,
                workspace_cwd: self.find_project_cwd(pid),
                project_id: Some(pid.to_string()),
                agent_key: Some(patrol_agent.clone()),
                initial_owner: Some(patrol_agent.clone()),
                creator_id: Some(default_deliver_to_agent(pid)),
                task_kind: Some(ha_types::TaskKind::Fast),
                ..TaskCreateInput::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        Ok(json!({
            "ok": true,
            "patrolInboxAddress": patrol_agent,
            "patrolReceiveUrl": format!("/api/patrol/{pid}/receive"),
            "taskId": created.snapshot.task_id,
        }))
    }

    /// Detects untriaged legacy project-level `PatrolJob`s (`!is_global_project(&j.project_id) && !j.legacy_scope_triaged`)
    /// without destroying or silently converting them, and delivers a consolidated startup triage item to `global:ceo`
    /// so CEO explicitly reclassifies each as either `project_timer` or `global_patrol`.
    pub fn enqueue_legacy_project_patrol_triage_for_ceo(self: &Arc<Self>) -> usize {
        let untriaged: Vec<PatrolJob> = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.patrol_jobs
                .values()
                .filter(|j| !ha_types::is_global_project(&j.project_id) && !j.legacy_scope_triaged)
                .cloned()
                .collect()
        };
        if untriaged.is_empty() {
            return 0;
        }
        let item_lines: Vec<String> = untriaged
            .iter()
            .map(|j| {
                format!(
                    "- `{}`（原项目：`{}` | 周期：{}）：「{}」— {}",
                    j.id,
                    j.project_id,
                    format_schedule_human(&j.schedule),
                    j.title,
                    j.description
                )
            })
            .collect();
        let summary = format!(
            "检测到 {} 个历史遗留的项目级巡检任务（现行规则：持久化巡检与记忆均为全局单例 `global:patrol` / `global:memory`，单项目周期任务使用 `timer.schedule`）：\n{}\n\n请逐条检查并调用 `patrol.update` 显式归口：\n1. 若属单项目业务定时任务 → `patrol.update(jobId=\"...\", reclassifyAs=\"project_timer\")`（转为对应项目 `<projectId>:explicit` 的周期定时任务）；\n2. 若属全局持久化健康/资源/多机巡检 → `patrol.update(jobId=\"...\", reclassifyAs=\"global_patrol\", scriptCommand=...)`（收编入 `global:patrol`，可按需绑定零 Token 聚合检测脚本）。",
            untriaged.len(),
            item_lines.join("\n")
        );
        let _ = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
            target_agent_key: ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
            project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
            category: ha_types::InboxCategory::Watchdog,
            priority: ha_types::InboxPriority::P1,
            title: format!(
                "历史项目级巡检归口分流（{} 项待 CEO 裁决）",
                untriaged.len()
            ),
            summary: summary.clone(),
            source: "framework-patrol-governance".to_string(),
            dedupe_key: Some("legacy_project_patrol_triage".to_string()),
            ref_task_id: None,
            ref_ticket_id: None,
        });
        let _ = self.send_agent_comm(
            "framework-patrol-governance",
            ha_types::DEFAULT_CEO_AGENT_KEY,
            "[启动巡检归口分流] 发现历史项目级巡检任务待归口",
            &summary,
        );
        untriaged.len()
    }

    pub(crate) fn restore_and_spawn_patrol_jobs(self: &Arc<Self>) {
        let path = self.patrol_jobs_file();
        let mut restored_jobs: Vec<PatrolJob> = Vec::new();
        let mut migrated_dirty = false;
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(jobs) = serde_json::from_str::<Vec<PatrolJob>>(&raw) {
                let now = Utc::now();
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                for mut j in jobs {
                    if j.inbox_address != ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY {
                        j.inbox_address = ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string();
                        migrated_dirty = true;
                    }
                    match j.runner_agent_key.as_deref() {
                        None => {
                            j.runner_agent_key =
                                Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string());
                            migrated_dirty = true;
                        }
                        Some(rk)
                            if rk != ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY
                                && ha_types::ConsoleAgentRole::from_agent_key(rk)
                                    == ha_types::ConsoleAgentRole::Patrol =>
                        {
                            j.runner_agent_key =
                                Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string());
                            migrated_dirty = true;
                        }
                        _ => {}
                    }
                    if ha_types::is_global_project(&j.project_id) && !j.legacy_scope_triaged {
                        j.legacy_scope_triaged = true;
                        migrated_dirty = true;
                    }
                    if j.enabled && j.next_run_at.is_none() {
                        if let Ok(next) = compute_next_run_at(&j.schedule, now) {
                            j.next_run_at = Some(next.to_rfc3339());
                            migrated_dirty = true;
                        }
                    }
                    restored_jobs.push(j.clone());
                    st.patrol_jobs.insert(j.id.clone(), j);
                }
            }
        }
        for job in &restored_jobs {
            if job
                .playbook_path
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            {
                if let Some(pb_path) = self.ensure_patrol_playbook_initialized(job) {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = st.patrol_jobs.get_mut(&job.id) {
                        entry.playbook_path = Some(pb_path);
                        migrated_dirty = true;
                    }
                }
            }
        }
        if migrated_dirty {
            self.save_patrol_jobs();
        }
        let _ = self.enqueue_legacy_project_patrol_triage_for_ceo();

        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(15));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if rt.get_startup_inference_gate().paused {
                    continue;
                }
                let now = Utc::now();
                let due_ids: Vec<String> = {
                    let st = rt.state.read().unwrap_or_else(|e| e.into_inner());
                    st.patrol_jobs
                        .values()
                        .filter(|j| j.enabled)
                        .filter_map(|j| {
                            let next_str = j.next_run_at.as_deref()?;
                            let next_dt =
                                DateTime::parse_from_rfc3339(next_str).ok()?.with_timezone(&Utc);
                            if next_dt <= now {
                                Some(j.id.clone())
                            } else {
                                None
                            }
                        })
                        .collect()
                };
                if rt.should_pause_background_patrols() {
                    continue;
                }
                for jid in due_ids {
                    let _ = rt.trigger_patrol_job_async(&jid, false).await;
                }
            }
        });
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
    let kind = match kind_raw.as_str() {
        "daily" | "cron" | "fixed_time" => PatrolScheduleKind::Daily,
        _ => PatrolScheduleKind::Interval,
    };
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
