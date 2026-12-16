use crate::CreateTrustLevel;
use crate::KernelRuntime;
use chrono::{DateTime, Utc};
use ha_operators::fsm::{
    classify_patrol_overview_card, enabled_patrol_operations, evaluate_patrol_run_finalization,
    evaluate_patrol_schedule_gate, PatrolOverviewCardFacts, PatrolRunFinalizationFacts,
    PatrolRunOutcomeClass, PatrolScheduleGateDecision, PatrolScheduleGateFacts, PatrolStateView,
};
use ha_operators::patrol_op::{
    build_patrol_execution_directive_with_playbook, build_patrol_playbook_template,
    compute_next_run_at, default_deliver_to_agent, format_schedule_human, validate_schedule,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    KernelError, PatrolActionItem, PatrolCheckState, PatrolCheckStatus, PatrolDeltaEntry,
    PatrolJob, PatrolSchedule, PatrolScheduleKind, TaskSnapshot, TaskStage, TaskStatus,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

const MAX_PATROL_DELTA_LOG: usize = 30;
const MIN_STALE_RUN_TIMEOUT_SECS: i64 = 300;
const MAX_STALE_RUN_TIMEOUT_SECS: i64 = 1_800;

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

fn is_meaningful_delta_text(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "无变化" | "无变更" | "暂无变化" | "暂无变更" | "no_change" | "no change" | "unchanged" | "none" | "-"
    )
}

fn stale_run_timeout_secs_for_schedule(schedule: &PatrolSchedule) -> i64 {
    match schedule.kind {
        PatrolScheduleKind::Interval => {
            let interval_secs = (schedule.interval_minutes.unwrap_or(30) as i64).saturating_mul(60);
            interval_secs.clamp(MIN_STALE_RUN_TIMEOUT_SECS, MAX_STALE_RUN_TIMEOUT_SECS)
        }
        PatrolScheduleKind::Daily => MAX_STALE_RUN_TIMEOUT_SECS,
    }
}

#[derive(Debug, Clone)]
pub struct CreatePatrolJobParams {
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub check_prompt: String,
    pub schedule: PatrolSchedule,
    pub deliver_to_agent_key: Option<String>,
    pub runner_agent_key: Option<String>,
    pub created_by_agent: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct UpdatePatrolJobParams {
    pub title: Option<String>,
    pub description: Option<String>,
    pub check_prompt: Option<String>,
    pub schedule: Option<PatrolSchedule>,
    pub deliver_to_agent_key: Option<String>,
    pub runner_agent_key: Option<String>,
    pub enabled: Option<bool>,
    pub check_state: Option<PatrolCheckState>,
    pub action_items: Option<Vec<PatrolActionItem>>,
    pub changed: Option<bool>,
    pub delta_summary: Option<String>,
    pub playbook_content: Option<String>,
}

/// Resolves the project's single fixed Patrol Agent (`<projectId>:patrol`).
/// Multiple patrol jobs on the same project share this single `<projectId>:patrol` runner,
/// woken by the framework at each job's scheduled trigger time.
pub fn resolve_patrol_runner_from_args(
    project_id: &str,
    runner_arg: Option<&str>,
    independent: Option<bool>,
) -> Option<String> {
    if let Some(raw) = runner_arg.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(raw.to_string());
    }
    if independent == Some(false) {
        return None;
    }
    Some(ha_types::default_patrol_agent_for_project(project_id))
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
        std::fs::read_to_string(path).ok().filter(|s| !s.trim().is_empty())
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
            if self.write_patrol_playbook(&job.project_id, &job.id, &tmpl).is_err() {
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
                Some(pid) => j.project_id == pid,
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

    pub fn create_patrol_job(&self, params: CreatePatrolJobParams) -> Result<PatrolJob, KernelError> {
        let title = params.title.trim().to_string();
        if title.is_empty() {
            return Err(KernelError::Invalid("巡检任务名称不能为空".into()));
        }
        let check_prompt = params.check_prompt.trim().to_string();
        if check_prompt.is_empty() {
            return Err(KernelError::Invalid("巡检检查内容（checkPrompt）不能为空".into()));
        }
        let now = Utc::now();
        validate_schedule(&params.schedule, now).map_err(KernelError::Invalid)?;
        let project_id = if params.project_id.trim().is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
        } else {
            params.project_id.trim().to_string()
        };
        let deliver_to = params
            .deliver_to_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| default_deliver_to_agent(&project_id));
        let description = if params.description.trim().is_empty() {
            format!("{}（{}，发现问题投递给 {}）", title, format_schedule_human(&params.schedule), deliver_to)
        } else {
            params.description.trim().to_string()
        };
        let next_run_at = if params.enabled {
            Some(compute_next_run_at(&params.schedule, now).map_err(KernelError::Invalid)?.to_rfc3339())
        } else {
            None
        };
        let now_str = now.to_rfc3339();
        let runner_agent_key = params
            .runner_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if let Some(ref rk) = runner_agent_key {
            let role = ha_types::ConsoleAgentRole::from_agent_key(rk);
            if !matches!(
                role,
                ha_types::ConsoleAgentRole::Patrol
                    | ha_types::ConsoleAgentRole::Explicit
                    | ha_types::ConsoleAgentRole::Ceo
            ) {
                return Err(KernelError::Invalid(format!(
                    "巡检执行体 runnerAgentKey 必须为 Patrol (:patrol) 或 Explicit/CEO 角色，禁止使用：{rk}"
                )));
            }
        }
        let inbox_address = ha_types::default_patrol_agent_for_project(&project_id);
        let job_id = format!("pjob-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut job = PatrolJob {
            id: job_id,
            project_id,
            title,
            description,
            check_prompt,
            schedule: params.schedule,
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
            if let Some(t) = params.title.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                job.title = t;
            }
            if let Some(d) = params.description.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                job.description = d;
            }
            if let Some(c) = params.check_prompt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                job.check_prompt = c;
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
                let role = ha_types::ConsoleAgentRole::from_agent_key(&runner);
                if !matches!(
                    role,
                    ha_types::ConsoleAgentRole::Patrol
                        | ha_types::ConsoleAgentRole::Explicit
                        | ha_types::ConsoleAgentRole::Ceo
                ) {
                    return Err(KernelError::Invalid(format!(
                        "巡检执行体 runnerAgentKey 必须为 Patrol (:patrol) 或 Explicit/CEO 角色，禁止使用：{runner}"
                    )));
                }
                job.runner_agent_key = Some(runner);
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
                    Some(compute_next_run_at(&job.schedule, now).map_err(KernelError::Invalid)?.to_rfc3339())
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
                cs_alert = matches!(cs.status, PatrolCheckStatus::Degraded | PatrolCheckStatus::Blocked);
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
            if job.inbox_address.trim().is_empty() {
                job.inbox_address = ha_types::default_patrol_agent_for_project(&job.project_id);
            }
            job.updated_at = now_str;
            job.clone()
        };
        self.save_patrol_jobs();
        self.broadcast_update("patrol.jobs_updated", json!({ "jobId": updated.id }));
        Ok(updated)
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

    pub fn trigger_patrol_job(self: &Arc<Self>, id: &str, manual: bool) -> Result<Value, KernelError> {
        self.trigger_patrol_job_with_payload(id, manual, None)
    }

    pub fn trigger_patrol_job_with_payload(
        self: &Arc<Self>,
        id: &str,
        manual: bool,
        payload: Option<PatrolTriggerPayload>,
    ) -> Result<Value, KernelError> {
        let now = Utc::now();
        let is_external_event = payload.is_some();
        let silence_key = format!("patrol-job:{id}");
        let silenced = if is_external_event && !manual {
            self.check_patrol_silence(&silence_key).is_some()
        } else {
            false
        };

        let (enabled, prev_active_tid, prev_last_run_at, prev_schedule, prev_ephemeral_tid) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let j = st
                .patrol_jobs
                .get(id)
                .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
            let open_tid = j
                .last_task_id
                .as_deref()
                .and_then(|tid| st.tasks.get(tid))
                .and_then(|t| {
                    let is_open = !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && matches!(
                            t.status,
                            TaskStatus::Created
                                | TaskStatus::Queued
                                | TaskStatus::Running
                                | TaskStatus::Waiting
                                | TaskStatus::Blocked
                        );
                    if is_open {
                        Some(t.task_id.clone())
                    } else {
                        None
                    }
                });
            (
                j.enabled,
                open_tid,
                j.last_run_at.clone(),
                j.schedule.clone(),
                j.ephemeral_last_task_id.clone(),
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
            PatrolScheduleGateDecision::SkipDisabled => {
                return Ok(json!({
                    "ok": true,
                    "skipped": true,
                    "reason": "patrol_disabled",
                    "job": self.get_patrol_job(id),
                }));
            }
            PatrolScheduleGateDecision::SkipSilenced => {
                let retry_after = self.check_patrol_silence(&silence_key);
                return Ok(json!({
                    "ok": true,
                    "suppressed": true,
                    "reason": "patrol_silence_window_active",
                    "retryAfterSecs": retry_after,
                    "job": self.get_patrol_job(id),
                }));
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
                return Ok(json!({
                    "ok": true,
                    "skipped": true,
                    "reason": "previous_patrol_still_running",
                    "activeTaskId": active_tid,
                    "job": self.get_patrol_job(id),
                }));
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
                            delta_summary: format!("上一轮巡检超时卡死（{stale_tid}），已自动回收并重开本轮"),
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
            }
            PatrolScheduleGateDecision::RunNow => {}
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
            if prev_active_tid.as_deref() != Some(old_ephemeral_tid.as_str()) {
                let _ = self.remove_task_entry(old_ephemeral_tid);
            }
        }

        let job = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let j = st
                .patrol_jobs
                .get_mut(id)
                .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
            j.last_run_at = Some(now.to_rfc3339());
            j.run_count = j.run_count.saturating_add(1);
            j.last_status = Some("running".into());
            j.last_summary = Some(if manual {
                "手动触发巡检中…".into()
            } else {
                "定时巡检触发中…".into()
            });
            j.ephemeral_last_task_id = None;
            if j.enabled {
                if let Ok(next) = compute_next_run_at(&j.schedule, now) {
                    j.next_run_at = Some(next.to_rfc3339());
                }
            }
            j.updated_at = now.to_rfc3339();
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
        let playbook_content = self.read_patrol_playbook(&job_with_pb.project_id, &job_with_pb.id);

        // Default to the project's Explicit Agent (or `global:ceo`); only run in parallel on
        // `<projectId>:patrol` when explicitly defined as a Patrol Agent (`runner_agent_key`).
        let executor_agent = job_with_pb
            .runner_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| default_deliver_to_agent(&job_with_pb.project_id));
        let mut directive =
            build_patrol_execution_directive_with_playbook(&job_with_pb, playbook_content.as_deref());
        let mut task_title = format!("[巡检] {}", job_with_pb.title);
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
                .unwrap_or("外部监控脚本检测到异常越阈");
            let metrics_block = p
                .metrics
                .as_ref()
                .map(|m| serde_json::to_string_pretty(m).unwrap_or_else(|_| m.to_string()))
                .unwrap_or_else(|| "{}".to_string());
            task_title = format!("[巡检告警 · {sev}] {}", job_with_pb.title);
            let ceo_key = ha_types::DEFAULT_CEO_AGENT_KEY;
            directive = format!(
                "[外部监控实时告警 Trigger]\n- 来源：{src}\n- 严重级别：{sev}\n- 告警摘要：{sum}\n- 现场指标快照：\n```json\n{metrics_block}\n```\n\n请立即按以下闭环执行：\n1. 聚焦当次告警与历史基线差异：核实当前真实状态与根因，明确对比之前是否新增/恶化/变化；系统资源危机在安全护栏内优先可逆止血；\n2. 严禁停留在观察，必须落实 Action Item：更新 `patrol.update(changed=true, checkState, actionItems)` 记录并在需要工程修复时查重 `bug.search` → 登记 Bug 交项目显式 Agent（同项目禁建内部合成 Ticket）；\n3. 若为 P0/局势升级，立即通过 `comm.send` / `ask.agent` 升级给全局 CEO（`{ceo_key}`）；\n4. 若现场现象、阈值或情况发生变化，必须在本轮自更新 `patrol.update` 软规则/Playbook 并写入增量记忆。\n\n---\n\n{directive}"
            );
        }
        let (patrol_provider, patrol_model) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let cfg = st.subagent_defaults.get("patrol");
            (
                cfg.and_then(|c| c.provider.clone()).filter(|s| !s.trim().is_empty()),
                cfg.and_then(|c| c.model.clone()).filter(|s| !s.trim().is_empty()),
            )
        };
        let created = self.create_task(
            TaskCreateInput {
                title: task_title,
                directive,
                workspace_cwd: self.find_project_cwd(&job_with_pb.project_id),
                project_id: Some(job_with_pb.project_id.clone()),
                agent_key: Some(executor_agent.clone()),
                initial_owner: Some(executor_agent),
                creator_id: Some(job_with_pb.deliver_to_agent_key.clone()),
                provider_id: patrol_provider,
                model_override: patrol_model,
                task_kind: Some(ha_types::TaskKind::Search),
                ..TaskCreateInput::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;

        let created_tid = created.snapshot.task_id.clone();
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(j) = st.patrol_jobs.get_mut(id) {
                j.last_task_id = Some(created_tid.clone());
                j.updated_at = Utc::now().to_rfc3339();
            }
        }
        self.save_patrol_jobs();
        self.broadcast_update(
            "patrol.jobs_updated",
            json!({ "jobId": id, "taskId": created_tid }),
        );
        Ok(json!({
            "ok": true,
            "job": self.get_patrol_job(id),
            "taskId": created_tid,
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
                .find(|j| j.last_task_id.as_deref() == Some(snap.task_id.as_str()))
                .map(|j| j.id.clone())
        };
        let Some(job_id) = matching_job_id else {
            return false;
        };

        let outcome = if snap.stage == Some(TaskStage::Closed)
            || matches!(snap.status, TaskStatus::Succeeded)
        {
            match snap.status {
                TaskStatus::Failed => PatrolRunOutcomeClass::Failed,
                TaskStatus::Stopped => PatrolRunOutcomeClass::Stopped,
                TaskStatus::Succeeded => PatrolRunOutcomeClass::Succeeded,
                _ => PatrolRunOutcomeClass::Succeeded,
            }
        } else {
            match snap.status {
                TaskStatus::Failed => PatrolRunOutcomeClass::Failed,
                TaskStatus::Stopped => PatrolRunOutcomeClass::Stopped,
                _ => PatrolRunOutcomeClass::NonTerminal,
            }
        };

        let journal_path = self.store.journal_path(&snap.task_id);
        let memory_already_committed = self.store.replay_fold(&journal_path, false, |seen, entry| {
            if entry.kind == "tool.call"
                && entry.data.get("name").and_then(Value::as_str) == Some("memory.commit_default")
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
                matches!(cs.status, PatrolCheckStatus::Degraded | PatrolCheckStatus::Blocked)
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

                job.last_status = Some(plan.next_last_status.to_string());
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

                let auto_memory = if plan.auto_commit_delta_memory {
                    Some((
                        job.project_id.clone(),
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
                    || job.last_status.as_deref() == Some("running") && job.last_task_id.as_deref().is_some_and(|tid| {
                        self.state.read().unwrap_or_else(|e| e.into_inner()).tasks.get(tid).is_some_and(|t| {
                            !t.archived && t.stage != Some(TaskStage::Closed) && matches!(t.status, TaskStatus::Queued | TaskStatus::Running)
                        })
                    });
                let check_status_alert = job.check_state.as_ref().is_some_and(|cs| {
                    matches!(cs.status, PatrolCheckStatus::Degraded | PatrolCheckStatus::Blocked)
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
                let project_name = if ha_types::is_global_project(&job.project_id) {
                    "全局 (CEO)".to_string()
                } else {
                    proj_names
                        .get(&job.project_id)
                        .cloned()
                        .unwrap_or_else(|| job.project_id.clone())
                };
                let playbook_path = job
                    .playbook_path
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| self.patrol_playbook_path(&job.project_id, &job.id).display().to_string());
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
                    obj.insert("highlightInGlobal".into(), json!(projection.highlight_in_global));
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

    /// Fixed per-project patrol receiving endpoint (`POST /api/patrol/{project_id}/receive`).
    /// Routes any incoming external webhook/script trigger to the project's single `<projectId>:patrol`
    /// Agent: triggers the specified `jobId`, or the project's enabled patrol job, or wakes
    /// `<projectId>:patrol` directly when no job is registered yet.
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
            .map(ToString::to_string)
            .or_else(|| {
                let jobs = self.list_patrol_jobs(Some(pid));
                jobs.iter()
                    .find(|j| j.project_id == pid && j.enabled)
                    .or_else(|| jobs.iter().find(|j| j.project_id == pid))
                    .map(|j| j.id.clone())
            });
        if let Some(jid) = target_job_id {
            return self.trigger_patrol_job_with_payload(&jid, false, Some(payload));
        }
        let patrol_agent = ha_types::default_patrol_agent_for_project(pid);
        let summary = payload
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("外部巡检事件触发");
        let source = payload
            .source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("external");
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
            "[固定巡检接收入口触发] 项目：{pid}\n固定接收地址：{patrol_agent}（/api/patrol/{pid}/receive）\n来源：{source} | 级别：{severity}\n摘要：{summary}\n指标快照：\n```json\n{metrics_str}\n```\n\n请核查现场状态并按三表（目标表 / 检查状态更新表 / Action Item 表）推进处置。"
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

    pub(crate) fn restore_and_spawn_patrol_jobs(self: &Arc<Self>) {
        let path = self.patrol_jobs_file();
        let mut restored_jobs: Vec<PatrolJob> = Vec::new();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(jobs) = serde_json::from_str::<Vec<PatrolJob>>(&raw) {
                let now = Utc::now();
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                for mut j in jobs {
                    if j.inbox_address.trim().is_empty() {
                        j.inbox_address = ha_types::default_patrol_agent_for_project(&j.project_id);
                    }
                    if j.runner_agent_key.is_none() {
                        j.runner_agent_key =
                            Some(ha_types::default_patrol_agent_for_project(&j.project_id));
                    }
                    if j.enabled && j.next_run_at.is_none() {
                        if let Ok(next) = compute_next_run_at(&j.schedule, now) {
                            j.next_run_at = Some(next.to_rfc3339());
                        }
                    }
                    restored_jobs.push(j.clone());
                    st.patrol_jobs.insert(j.id.clone(), j);
                }
            }
        }
        for job in &restored_jobs {
            if job.playbook_path.as_deref().is_none_or(|s| s.trim().is_empty()) {
                if let Some(pb_path) = self.ensure_patrol_playbook_initialized(job) {
                    let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = st.patrol_jobs.get_mut(&job.id) {
                        entry.playbook_path = Some(pb_path);
                    }
                }
            }
        }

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
                            let next_dt = DateTime::parse_from_rfc3339(next_str).ok()?.with_timezone(&Utc);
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
                    let _ = rt.trigger_patrol_job(&jid, false);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn patrol_defaults_to_explicit_and_allows_parallel_patrol_runtime_when_defined() {
        let tmp = std::env::temp_dir().join(format!("ha-patrol-role-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // 1. Default patrol job executes on Explicit Agent (`proj-a:explicit`)
        let job_default = rt
            .create_patrol_job(CreatePatrolJobParams {
                project_id: "proj-a".into(),
                title: "默认显式巡检".into(),
                description: "核查构建与错误日志".into(),
                check_prompt: "Action items: 1) 错误>0则建Bug; 2) 阈值变化则调patrol.update".into(),
                schedule: PatrolSchedule {
                    kind: PatrolScheduleKind::Interval,
                    interval_minutes: Some(30),
                    time_of_day: None,
                    weekdays: Vec::new(),
                    timezone: "Asia/Shanghai".into(),
                },
                deliver_to_agent_key: None,
                runner_agent_key: None,
                created_by_agent: "proj-a:explicit".into(),
                enabled: true,
            })
            .unwrap();
        let trig_default = rt.trigger_patrol_job(&job_default.id, true).unwrap();
        let tid_default = trig_default["taskId"].as_str().unwrap().to_string();
        let snap_default = rt.get_task(&tid_default).unwrap().snapshot;
        assert_eq!(snap_default.agent_key.as_deref(), Some("proj-a:explicit"));
        assert!(snap_default.directive.contains("Action Items"));
        assert!(snap_default.directive.contains("patrol.update"));

        // 2. Independent patrol runtime executes on `proj-a:patrol` (parallel to `proj-a:explicit`)
        let runner = resolve_patrol_runner_from_args("proj-a", None, Some(true));
        assert_eq!(runner.as_deref(), Some("proj-a:patrol"));
        let job_parallel = rt
            .create_patrol_job(CreatePatrolJobParams {
                project_id: "proj-a".into(),
                title: "独立并行巡检".into(),
                description: "并行巡检生产端口".into(),
                check_prompt: "Action items: 异常则ticket.create并必要时plan.update".into(),
                schedule: PatrolSchedule {
                    kind: PatrolScheduleKind::Interval,
                    interval_minutes: Some(15),
                    time_of_day: None,
                    weekdays: Vec::new(),
                    timezone: "Asia/Shanghai".into(),
                },
                deliver_to_agent_key: Some("proj-a:explicit".into()),
                runner_agent_key: runner,
                created_by_agent: "proj-a:explicit".into(),
                enabled: true,
            })
            .unwrap();
        let trig_parallel = rt.trigger_patrol_job(&job_parallel.id, true).unwrap();
        let tid_parallel = trig_parallel["taskId"].as_str().unwrap().to_string();
        let snap_parallel = rt.get_task(&tid_parallel).unwrap().snapshot;
        assert_eq!(snap_parallel.agent_key.as_deref(), Some("proj-a:patrol"));
        assert_eq!(
            ha_types::ConsoleAgentRole::from_agent_key("proj-a:patrol"),
            ha_types::ConsoleAgentRole::Patrol
        );
        let patrol_tools = ha_config::default_allowed_tools(ha_types::ConsoleAgentRole::Patrol);
        assert!(patrol_tools.contains(&"patrol.update"));
        assert!(patrol_tools.contains(&"ask.agent"));
        assert!(!patrol_tools.contains(&"ask.user"));

        // 3. Reject non-patrol/non-explicit runner roles (e.g. `:implicit`)
        let bad = rt.create_patrol_job(CreatePatrolJobParams {
            project_id: "proj-a".into(),
            title: "非法执行体".into(),
            description: "x".into(),
            check_prompt: "y".into(),
            schedule: PatrolSchedule {
                kind: PatrolScheduleKind::Interval,
                interval_minutes: Some(30),
                time_of_day: None,
                weekdays: Vec::new(),
                timezone: "Asia/Shanghai".into(),
            },
            deliver_to_agent_key: None,
            runner_agent_key: Some("proj-a:implicit".into()),
            created_by_agent: "proj-a:explicit".into(),
            enabled: true,
        });
        assert!(bad.is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn patrol_delta_finalization_no_change_prunes_and_changed_commits_memory() {
        let tmp = std::env::temp_dir().join(format!("ha-patrol-delta-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let job = rt
            .create_patrol_job(CreatePatrolJobParams {
                project_id: "proj-delta".into(),
                title: "增量与 Playbook 测试".into(),
                description: "验证增量记忆与无变化清理".into(),
                check_prompt: "检查服务健康".into(),
                schedule: PatrolSchedule {
                    kind: PatrolScheduleKind::Interval,
                    interval_minutes: Some(15),
                    time_of_day: None,
                    weekdays: Vec::new(),
                    timezone: "Asia/Shanghai".into(),
                },
                deliver_to_agent_key: None,
                runner_agent_key: resolve_patrol_runner_from_args("proj-delta", None, Some(true)),
                created_by_agent: "proj-delta:explicit".into(),
                enabled: true,
            })
            .unwrap();
        assert!(job.playbook_path.as_deref().is_some_and(|p| std::path::Path::new(p).is_file()));

        // Update playbook directly
        let updated = rt
            .update_patrol_job(
                &job.id,
                UpdatePatrolJobParams {
                    playbook_content: Some("# 自定义 Playbook\n- 经验 1\n".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(rt
            .read_patrol_playbook("proj-delta", &updated.id)
            .unwrap()
            .contains("经验 1"));

        // Run 1: No change -> ephemeral_last_task_id set, no stream memory committed
        let t1 = rt.trigger_patrol_job(&job.id, false).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let _ = rt
            .update_patrol_job(
                &job.id,
                UpdatePatrolJobParams {
                    changed: Some(false),
                    delta_summary: Some("无变化".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut s1 = rt.get_task(&t1).unwrap().snapshot;
        s1.status = TaskStatus::Succeeded;
        s1.stage = Some(TaskStage::Closed);
        {
            let mut st = rt.write_state();
            st.active.remove(&t1);
            st.tasks.insert(t1.clone(), s1.clone());
        }
        assert!(rt.on_patrol_task_turn_finalized(&s1));

        let after_1 = rt.get_patrol_job(&job.id).unwrap();
        assert_eq!(after_1.last_status.as_deref(), Some("ok"));
        assert_eq!(after_1.ephemeral_last_task_id.as_deref(), Some(t1.as_str()));
        assert_eq!(after_1.delta_log.len(), 1);
        assert!(!after_1.delta_log[0].changed);
        assert!(!rt.is_task_memorized("proj-delta", &t1));

        // Run 2: Change detected -> t1 pruned on trigger, delta memory committed, evidence kept
        let t2 = rt.trigger_patrol_job(&job.id, false).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(rt.get_task(&t1).is_none(), "previous no-change run must be pruned on next trigger");
        let _ = rt
            .update_patrol_job(
                &job.id,
                UpdatePatrolJobParams {
                    changed: Some(true),
                    delta_summary: Some("错误率上升到 5%".into()),
                    check_state: Some(PatrolCheckState {
                        status: PatrolCheckStatus::Degraded,
                        state_summary: "延迟升高".into(),
                        last_delta: "错误率上升到 5%".into(),
                        next_check_focus: "继续观察恢复".into(),
                        updated_at: String::new(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut s2 = rt.get_task(&t2).unwrap().snapshot;
        s2.status = TaskStatus::Succeeded;
        s2.stage = Some(TaskStage::Closed);
        {
            let mut st = rt.write_state();
            st.active.remove(&t2);
            st.tasks.insert(t2.clone(), s2.clone());
        }
        assert!(rt.on_patrol_task_turn_finalized(&s2));

        let after_2 = rt.get_patrol_job(&job.id).unwrap();
        assert_eq!(after_2.last_status.as_deref(), Some("degraded"));
        assert_eq!(after_2.delta_log.len(), 2);
        assert!(after_2.delta_log[1].changed);
        assert!(rt.is_task_memorized("proj-delta", &t2));

        let cards = rt.project_patrol_jobs_for_overview(Some("proj-delta"));
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["runtimeState"], "alert");
        assert!(cards[0]["playbookContent"].as_str().unwrap().contains("经验 1"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn patrol_stale_run_recovers_automatically_and_bypasses_external_silence() {
        let tmp = std::env::temp_dir().join(format!("ha-patrol-stale-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let job = rt
            .create_patrol_job(CreatePatrolJobParams {
                project_id: "proj-stale".into(),
                title: "防卡死与高频巡检".into(),
                description: "测试短周期不被外部静默拦截及卡死自动回收".into(),
                check_prompt: "检查状态".into(),
                schedule: PatrolSchedule {
                    kind: PatrolScheduleKind::Interval,
                    interval_minutes: Some(5),
                    time_of_day: None,
                    weekdays: Vec::new(),
                    timezone: "Asia/Shanghai".into(),
                },
                deliver_to_agent_key: None,
                runner_agent_key: None,
                created_by_agent: "proj-stale:explicit".into(),
                enabled: true,
            })
            .unwrap();

        // Even if external silence window is active, scheduled tick is not suppressed
        let _ = rt.silence_patrol_source(&format!("patrol-job:{}", job.id), 3600, "test", "admin", false);
        let t1 = rt.trigger_patrol_job(&job.id, false).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();

        // Simulate t1 stuck open in Waiting beyond stale timeout (>300s)
        {
            let mut st = rt.write_state();
            if let Some(task) = st.tasks.get_mut(&t1) {
                task.status = TaskStatus::Waiting;
            }
            if let Some(j) = st.patrol_jobs.get_mut(&job.id) {
                j.last_run_at = Some((Utc::now() - chrono::Duration::seconds(400)).to_rfc3339());
            }
        }
        let trig2 = rt.trigger_patrol_job(&job.id, false).unwrap();
        assert!(trig2["skipped"].is_null());
        let t2 = trig2["taskId"].as_str().unwrap().to_string();
        assert_ne!(t1, t2);
        assert!(rt.get_task(&t1).is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn project_patrol_task_inherits_registered_project_workspace_cwd() {
        let tmp = std::env::temp_dir().join(format!("ha-patrol-cwd-{}", uuid::Uuid::new_v4().simple()));
        let data_root = tmp.join("data");
        let proj_ws = tmp.join("project-ws");
        std::fs::create_dir_all(&data_root).unwrap();
        std::fs::create_dir_all(&proj_ws).unwrap();

        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(data_root.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("PatrolProj", &proj_ws.display().to_string());
        let pid = ws.projects[0].id.clone();

        let job = rt
            .create_patrol_job(CreatePatrolJobParams {
                project_id: pid.clone(),
                title: "工作区目录绑定测试".into(),
                description: "确认巡检任务继承项目工作区".into(),
                check_prompt: "检查项目文件".into(),
                schedule: PatrolSchedule {
                    kind: PatrolScheduleKind::Interval,
                    interval_minutes: Some(30),
                    time_of_day: None,
                    weekdays: Vec::new(),
                    timezone: "Asia/Shanghai".into(),
                },
                deliver_to_agent_key: None,
                runner_agent_key: resolve_patrol_runner_from_args(&pid, None, Some(true)),
                created_by_agent: format!("{pid}:explicit"),
                enabled: true,
            })
            .unwrap();

        let tid = rt.trigger_patrol_job(&job.id, true).unwrap()["taskId"]
            .as_str()
            .unwrap()
            .to_string();
        let snap = rt.get_task(&tid).unwrap().snapshot;
        assert_eq!(
            snap.workspace_cwd.as_deref(),
            Some(proj_ws.to_string_lossy().as_ref())
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
