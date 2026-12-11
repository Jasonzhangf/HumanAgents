use crate::CreateTrustLevel;
use crate::KernelRuntime;
use chrono::{DateTime, Utc};
use ha_operators::patrol_op::{
    build_patrol_execution_directive, compute_next_run_at, default_deliver_to_agent,
    format_schedule_human, validate_schedule,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    KernelError, PatrolActionItem, PatrolCheckState, PatrolJob, PatrolSchedule, PatrolScheduleKind,
};
use serde_json::{json, Value};
use std::sync::Arc;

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
    fn patrol_jobs_file(&self) -> std::path::PathBuf {
        self.config.data_root.join("patrol-jobs.json")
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
        let job = PatrolJob {
            id: format!("pjob-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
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
            run_count: 0,
            check_state: None,
            action_items: Vec::new(),
        };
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
            if let Some(mut cs) = params.check_state {
                if cs.updated_at.trim().is_empty() {
                    cs.updated_at = now.to_rfc3339();
                }
                job.check_state = Some(cs);
            }
            if let Some(items) = params.action_items {
                job.action_items = items;
            }
            if job.inbox_address.trim().is_empty() {
                job.inbox_address = ha_types::default_patrol_agent_for_project(&job.project_id);
            }
            job.updated_at = now.to_rfc3339();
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
        // Mandatory persisted post-wakeup silence window for external triggers (ignores caller-supplied
        // `cooldownSecs` so no external script can bypass rate limiting or reset silence across restarts).
        if !manual {
            let silence_key = format!("patrol-job:{id}");
            if let Some(retry_after) = self.check_patrol_silence(&silence_key) {
                return Ok(json!({
                    "ok": true,
                    "suppressed": true,
                    "reason": "patrol_silence_window_active",
                    "retryAfterSecs": retry_after,
                    "job": self.get_patrol_job(id),
                }));
            }
            let _ = self.silence_patrol_source(
                &silence_key,
                crate::patrol_pool::DEFAULT_PATROL_SILENCE_SECS,
                "auto_post_wakeup_silence_job_trigger",
                "patrol-trigger-guard",
                false,
            );
        }
        // Prevent overlapping patrol runs from fighting with an in-flight patrol task.
        let prev_in_flight = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.patrol_jobs
                .get(id)
                .and_then(|j| j.last_task_id.as_deref())
                .and_then(|tid| st.tasks.get(tid))
                .and_then(|t| {
                    let is_open = !t.archived
                        && t.stage != Some(ha_types::TaskStage::Closed)
                        && matches!(
                            t.status,
                            ha_types::TaskStatus::Created
                                | ha_types::TaskStatus::Queued
                                | ha_types::TaskStatus::Running
                                | ha_types::TaskStatus::Waiting
                                | ha_types::TaskStatus::Blocked
                        );
                    if is_open {
                        Some(t.task_id.clone())
                    } else {
                        None
                    }
                })
        };
        if let Some(active_tid) = prev_in_flight {
            if !manual {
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
            if j.enabled {
                if let Ok(next) = compute_next_run_at(&j.schedule, now) {
                    j.next_run_at = Some(next.to_rfc3339());
                }
            }
            j.updated_at = now.to_rfc3339();
            j.clone()
        };

        // Default to the project's Explicit Agent (or `global:ceo`); only run in parallel on
        // `<projectId>:patrol` when explicitly defined as a Patrol Agent (`runner_agent_key`).
        let executor_agent = job
            .runner_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| default_deliver_to_agent(&job.project_id));
        let mut directive = build_patrol_execution_directive(&job);
        let mut task_title = format!("[巡检] {}", job.title);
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
            task_title = format!("[巡检告警 · {sev}] {}", job.title);
            let ceo_key = ha_types::DEFAULT_CEO_AGENT_KEY;
            directive = format!(
                "[外部监控实时告警 Trigger]\n- 来源：{src}\n- 严重级别：{sev}\n- 告警摘要：{sum}\n- 现场指标快照：\n```json\n{metrics_block}\n```\n\n请立即按以下闭环执行：\n1. 聚焦当次告警与历史基线差异：核实当前真实状态与根因，明确对比之前是否新增/恶化/变化；系统资源危机在安全护栏内优先可逆止血；\n2. 严禁停留在观察，必须落实 Action Item：更新 `patrol.update(checkState, actionItems)` 记录并在需要工程修复时查重 `bug.search` → 登记 Bug 交项目显式 Agent；\n3. 若为 P0/局势升级，立即通过 `ask.agent` 与 `comm.send` 通知全局 CEO（`{ceo_key}`）；\n4. 若现场现象、阈值或情况发生变化，必须在本轮调用 `patrol.update` 修正巡检目标与检查项。\n\n---\n\n{directive}"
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
                workspace_cwd: None,
                project_id: Some(job.project_id.clone()),
                agent_key: Some(executor_agent.clone()),
                initial_owner: Some(executor_agent),
                creator_id: Some(job.deliver_to_agent_key.clone()),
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
                    st.patrol_jobs.insert(j.id.clone(), j);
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
}
