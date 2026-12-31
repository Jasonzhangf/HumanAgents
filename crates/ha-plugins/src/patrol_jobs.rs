use ha_runtime::patrol_jobs::{
    BUILTIN_HOST_CLUSTER_HEALTH_SCRIPT,
    CreatePatrolJobParams, PatrolTriggerPayload, UpdatePatrolJobParams,
};
use ha_runtime::plugins::{PatrolPlugin, PluginFuture};
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use chrono::{DateTime, Utc};
use ha_operators::fsm::patrol_fsm_op::classify_patrol_task_outcome;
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
    KernelError, PatrolCheckState, PatrolCheckStatus, PatrolDeltaEntry,
    PatrolJob, TaskSnapshot,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use pipeline_runtime::operators::parse_gate;

type PrecomputedScriptResult = (bool, Option<i32>, String, String);

const MAX_PATROL_DELTA_LOG: usize = 30;
const DEFAULT_PATROL_SCRIPT_TIMEOUT_SECS: u64 = 120;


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

pub struct DefaultPatrolPlugin;

impl DefaultPatrolPlugin {
    fn patrol_jobs_file(&self, rt: &KernelRuntime) -> PathBuf {
        rt.config.data_root.join("patrol-jobs.json")
    }

    fn patrol_jobs_table(&self, rt: &KernelRuntime) -> ha_store::TypedStateTable<Vec<PatrolJob>> {
        ha_store::TypedStateTable::new(self.patrol_jobs_file(rt))
    }

    pub fn patrol_playbook_path(&self, rt: &KernelRuntime, project_id: &str, job_id: &str) -> PathBuf {
        rt.config
            .data_root
            .join("patrol")
            .join("playbooks")
            .join(sanitize_patrol_id_segment(project_id))
            .join(format!("{}.md", sanitize_patrol_id_segment(job_id)))
    }

    pub fn read_patrol_playbook(&self, rt: &KernelRuntime, project_id: &str, job_id: &str) -> Option<String> {
        let path = self.patrol_playbook_path(rt, project_id, job_id);
        std::fs::read_to_string(path)
            .ok()
            .filter(|s| !s.trim().is_empty())
    }

    pub fn write_patrol_playbook(
        &self, rt: &KernelRuntime,
        project_id: &str,
        job_id: &str,
        content: &str,
    ) -> Result<PathBuf, KernelError> {
        let path = self.patrol_playbook_path(rt, project_id, job_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        ha_store::write_file_atomic(&path, content)?;
        Ok(path)
    }

    fn ensure_patrol_playbook_initialized(&self, rt: &KernelRuntime, job: &PatrolJob) -> Option<String> {
        let path = self.patrol_playbook_path(rt, &job.project_id, &job.id);
        if !path.is_file() {
            let tmpl = build_patrol_playbook_template(job);
            if self
                .write_patrol_playbook(rt, &job.project_id, &job.id, &tmpl)
                .is_err()
            {
                return None;
            }
        }
        Some(path.display().to_string())
    }

    fn save_patrol_jobs(&self, rt: &KernelRuntime) {
        let mut jobs: Vec<PatrolJob> = rt.with_patrol_jobs(|m| m.values().cloned().collect());
        jobs.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        if let Err(e) = self.patrol_jobs_table(rt).write(&jobs) {
            eprintln!("[ha-runtime] save_patrol_jobs failed: {e}");
        }
    }

    pub fn list_patrol_jobs(&self, rt: &KernelRuntime, project_id: Option<&str>) -> Vec<PatrolJob> {
        let pid_filter = parse_gate::first_non_empty(&[project_id.as_deref()]);
        let mut jobs: Vec<PatrolJob> = rt.with_patrol_jobs(|m| {
            m.values()
                .filter(|j| match pid_filter {
                    None => true,
                    Some(pid) if ha_types::is_global_project(pid) => true,
                    Some(pid) => {
                        j.project_id == pid || j.target_project_ids.iter().any(|t| t == pid)
                    }
                })
                .cloned()
                .collect()
        });
        jobs.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        jobs
    }

    pub fn get_patrol_job(&self, rt: &KernelRuntime, id: &str) -> Option<PatrolJob> {
        rt.with_patrol_jobs(|m| m.get(id).cloned())
    }

    pub fn create_patrol_job(
        &self, rt: &KernelRuntime,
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
        let runner_agent_key = match params
            .runner_agent_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(
                ha_operators::subjects::s7_patrol_telemetry::plan_patrol_runner_key(raw)
                    .map_err(KernelError::Invalid)?,
            ),
            None => None,
        };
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
        if let Some(pb_path) = self.ensure_patrol_playbook_initialized(rt, &job) {
            job.playbook_path = Some(pb_path);
        }
        rt.with_patrol_jobs_mut(|patrol_jobs| {
            patrol_jobs.insert(job.id.clone(), job.clone());
        });
        self.save_patrol_jobs(rt);
        rt.broadcast_update("patrol.jobs_updated", json!({ "jobId": job.id }));
        Ok(job)
    }

    pub fn update_patrol_job(
        &self, rt: &KernelRuntime,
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
            .get_patrol_job(rt, id)
            .map(|j| j.project_id)
            .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
        let written_playbook_path = if let Some(ref pb_content) = playbook_to_write {
            Some(
                self.write_patrol_playbook(rt, &existing_proj, id, pb_content)?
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

        let updated = rt.with_patrol_jobs_mut(|patrol_jobs| {
            let job = patrol_jobs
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
                job.runner_agent_key = Some(
                    ha_operators::subjects::s7_patrol_telemetry::plan_patrol_runner_key(&runner)
                        .map_err(KernelError::Invalid)?,
                );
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
            let check_plan = ha_operators::subjects::s7_patrol_telemetry::plan_patrol_check_update(
                params.check_state.as_ref(),
                delta_summary_arg.as_deref(),
                params.changed,
            );
            if let Some(mut cs) = params.check_state {
                if check_plan.fill_updated_at {
                    cs.updated_at = now_str.clone();
                }
                job.check_state = Some(cs);
            }
            if let Some(items) = params.action_items {
                job.action_items = items;
            }
            if let Some(pb_path) = written_playbook_path {
                job.playbook_path = Some(pb_path);
            }
            if let Some(delta_txt) = check_plan.last_delta_from_arg_or_cs {
                job.last_delta = Some(delta_txt);
            }
            if check_plan.set_last_changed {
                job.last_changed_at = Some(now_str.clone());
            }
            job.inbox_address = ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string();
            job.updated_at = now_str;
            Ok::<_, KernelError>(job.clone())
        })?;
        self.save_patrol_jobs(rt);
        rt.broadcast_update("patrol.jobs_updated", json!({ "jobId": updated.id }));
        Ok(updated)
    }

    /// Reclassifies a legacy project-scoped `PatrolJob` per CEO triage (`PATROL_RECLASSIFY_MODE_TABLE`):
    /// - `project_timer`: converts into a project-level recurring timed task (`TimerScheduleRecord`) and deletes the `PatrolJob`.
    /// - `global_patrol`: adopts into `global` under `global:patrol`, preserving target project scope and playbook.
    pub fn reclassify_patrol_job(
        &self, rt: &Arc<KernelRuntime>,
        id: &str,
        mode_raw: &str,
        mut params: UpdatePatrolJobParams,
    ) -> Result<Value, KernelError> {
        let action = evaluate_patrol_reclassify_mode(mode_raw).map_err(KernelError::Invalid)?;
        params.reclassify_as = None;
        let existing = self
            .get_patrol_job(rt, id)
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
                let timer = rt.schedule_recurring_timer(
                    &holder,
                    Some(target_pid),
                    title,
                    &reason,
                    schedule,
                )?;
                self.delete_patrol_job(rt, id)?;
                Ok(json!({
                    "ok": true,
                    "reclassifiedAs": "project_timer",
                    "deletedJobId": id,
                    "timer": timer,
                }))
            }
            PatrolReclassifyAction::AdoptIntoGlobalPatrol => {
                let old_pb = self.read_patrol_playbook(rt, &existing.project_id, id);
                let new_pb_path = if let Some(ref pb) = old_pb {
                    self.write_patrol_playbook(rt, ha_types::DEFAULT_GLOBAL_PROJECT_ID, id, pb)
                        .ok()
                        .map(|p| p.display().to_string())
                } else {
                    None
                };
                rt.with_patrol_jobs_mut(|patrol_jobs| {
                    if let Some(job) = patrol_jobs.get_mut(id) {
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
                });
                let updated = self.update_patrol_job(rt, id, params)?;
                Ok(json!({
                    "ok": true,
                    "reclassifiedAs": "global_patrol",
                    "job": updated,
                }))
            }
        }
    }

    pub fn delete_patrol_job(&self, rt: &KernelRuntime, id: &str) -> Result<bool, KernelError> {
        let removed = rt.with_patrol_jobs_mut(|patrol_jobs| patrol_jobs.remove(id).is_some());
        if !removed {
            return Err(KernelError::Invalid(format!("patrol job not found: {id}")));
        }
        self.save_patrol_jobs(rt);
        rt.broadcast_update("patrol.jobs_updated", json!({ "deletedJobId": id }));
        Ok(true)
    }

    /// Built-in zero-token consolidated host + ZTerm multi-server resource check
    /// (`scriptCommand = "builtin:host-cluster-health"`).
    pub fn run_builtin_host_cluster_health_probe(&self, rt: &KernelRuntime) -> (i32, String, String) {
        let (active_len, queue_len, cached_metrics) = rt.snapshot_system_metrics_for_patrol();
        let now_ms = ha_runtime::KernelRuntime::now_epoch_ms_for_plugin();
        let metrics = match cached_metrics {
            Some(m) if now_ms.saturating_sub(m.sampled_at_ms) <= 15_000 => m,
            _ => ha_runtime::system_metrics::collect_system_metrics_blocking(
                &rt.config.data_root,
                active_len,
                queue_len,
            ),
        };
        let (
            local_node_id,
            total_peers,
            offline_peers,
            overloaded_peers,
            disconnected_from_active_ceo,
        ) = rt.snapshot_cluster_health_for_patrol();

        let mut local_overload = false;
        let mut alerts: Vec<String> = Vec::new();
        let cpu_pressure = ha_runtime::system_metrics::cpu_pressure_pct(
            metrics.cpu_usage_pct,
            metrics.load_avg_1m,
            metrics.cpu_cores,
        );
        if cpu_pressure >= 92.0 {
            local_overload = true;
            let load_note = metrics
                .load_avg_1m
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|load| format!("，load1m {load:.2} / {} 核", metrics.cpu_cores.max(1)))
                .unwrap_or_default();
            alerts.push(format!(
                "本机 CPU 压力过高（压力 {:.1}%，占用 {:.1}%{}）",
                cpu_pressure, metrics.cpu_usage_pct, load_note
            ));
        }
        if metrics.memory_used_pct >= 92.0 {
            local_overload = true;
            alerts.push(format!("本机内存占用过高 ({:.1}%)", metrics.memory_used_pct));
        }
        if metrics.disk.used_pct >= 92.0 {
            local_overload = true;
            alerts.push(format!("本机磁盘空间越阈 ({:.1}%)", metrics.disk.used_pct));
        }
        if !overloaded_peers.is_empty() {
            alerts.push(format!("远端集群机器水位越阈: {}", overloaded_peers.join(" | ")));
        }
        if !offline_peers.is_empty() {
            alerts.push(format!("集群节点离线: {}", offline_peers.join(", ")));
        }

        let local_self_protection = if local_overload && disconnected_from_active_ceo {
            Some(rt.apply_disconnected_local_self_protection(
                "local_resource_overload_while_disconnected_from_active_ceo",
            ))
        } else {
            None
        };

        let is_alert = !alerts.is_empty();
        let summary = if is_alert {
            format!("主机与多节点资源巡检异常：{}", alerts.join("；"))
        } else {
            format!(
                "主机与多节点资源正常（CPU 压力 {:.1}% / 占用 {:.1}% / {:.2}load@{}核，内存 {:.1}%，磁盘 {:.1}%，对等节点 {}/{} 在线）",
                cpu_pressure,
                metrics.cpu_usage_pct,
                metrics.load_avg_1m.unwrap_or(0.0),
                metrics.cpu_cores.max(1),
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
            "cpuCores": metrics.cpu_cores,
            "cpuLoadAvg1m": metrics.load_avg_1m,
            "cpuPressurePct": cpu_pressure,
            "memoryUsedPct": metrics.memory_used_pct,
            "diskUsedPct": metrics.disk.used_pct,
            "peerCount": total_peers,
            "offlinePeers": offline_peers,
            "overloadedPeers": overloaded_peers,
            "disconnectedFromActiveCeo": disconnected_from_active_ceo,
            "localSelfProtection": local_self_protection,
        });
        (if is_alert { 1 } else { 0 }, payload.to_string(), String::new())
    }

    fn execute_patrol_script_blocking(
        &self, rt: &KernelRuntime,
        script_cmd: &str,
        timeout_secs: u64,
        cwd: Option<PathBuf>,
    ) -> (bool, Option<i32>, String, String) {
        let trimmed = script_cmd.trim();
        if trimmed == BUILTIN_HOST_CLUSTER_HEALTH_SCRIPT
            || trimmed == "builtin:global-resource-check"
        {
            let (code, out, err) = self.run_builtin_host_cluster_health_probe(rt);
            return (false, Some(code), out, err);
        }
        let (_, shell_path) = ha_runtime::platform::default_shell();
        let mut cmd = std::process::Command::new(shell_path);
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
                        if let Err(err) = child.kill() {
                            eprintln!("[ha-runtime][patrol_jobs] child kill failed: {err}");
                        }
                        if let Err(err) = child.wait() {
                            eprintln!("[ha-runtime][patrol_jobs] child wait failed: {err}");
                        }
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
        &self, rt: &Arc<KernelRuntime>,
        script_cmd: &str,
        timeout_secs: u64,
        cwd: Option<PathBuf>,
    ) -> (bool, Option<i32>, String, String) {
        let trimmed = script_cmd.trim().to_string();
        let bounded = timeout_secs.clamp(5, 600);
        if trimmed == BUILTIN_HOST_CLUSTER_HEALTH_SCRIPT
            || trimmed == "builtin:global-resource-check"
        {
            let rt_bg = Arc::clone(rt);
            return tokio::task::spawn_blocking(move || {
                let (code, out, err) = DefaultPatrolPlugin.run_builtin_host_cluster_health_probe(&rt_bg);
                (false, Some(code), out, err)
            })
            .await
            .unwrap_or_else(|e| (false, Some(1), String::new(), e.to_string()));
        }
        let mut req = ha_runtime::platform::ShellRequest::new(trimmed.clone());
        req.kill_on_drop = true;
        if let Some(dir) = cwd.filter(|d| d.is_dir()) {
            req.cwd = Some(dir.to_path_buf());
        }
        let child = match ha_runtime::platform::spawn_shell(&req) {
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
        &self, rt: &KernelRuntime,
        job: &PatrolJob,
    ) -> Vec<(String, String, Option<String>)> {
        let known_projects = rt.list_workspace_projects_for_patrol();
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
                            (pid.clone(), pid.clone(), rt.find_project_cwd(pid))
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
                        rt.find_project_cwd(&job.project_id),
                    )
                })];
        }
        if known_projects.is_empty() {
            vec![(
                ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string(),
                "Global".to_string(),
                rt.find_project_cwd(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
            )]
        } else {
            known_projects
        }
    }

    pub fn trigger_patrol_job(
        &self, rt: &Arc<KernelRuntime>,
        id: &str,
        manual: bool,
    ) -> Result<Value, KernelError> {
        self.trigger_patrol_job_with_payload(rt, id, manual, None)
    }

    /// Async entry point used by the 15s daemon scheduler and HTTP `patrol.trigger` route
    /// so Track-1 zero-token scripts execute asynchronously without blocking Tokio worker threads.
    pub async fn trigger_patrol_job_async(
        &self, rt: &Arc<KernelRuntime>,
        id: &str,
        manual: bool,
    ) -> Result<Value, KernelError> {
        let maybe_script = self
            .get_patrol_job(rt, id)
            .and_then(|j| {
                j.script_command
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .map(|cmd| (cmd, j.script_timeout_secs, j.project_id))
            });
        if let Some((script_cmd, timeout_opt, proj_id)) = maybe_script {
            let prechecked = self.precheck_patrol_gate_only(rt, id, manual, false)?;
            if let Some(early_resp) = prechecked {
                return Ok(early_resp);
            }
            let cwd = rt
                .find_project_cwd(&proj_id)
                .map(PathBuf::from);
            let script_result = self
                .execute_patrol_script_async(
                    rt,
                    &script_cmd,
                    timeout_opt.unwrap_or(DEFAULT_PATROL_SCRIPT_TIMEOUT_SECS),
                    cwd,
                )
                .await;
            return self.finish_patrol_trigger_after_optional_script(rt, 
                id,
                manual,
                None,
                Some((&script_cmd, script_result)),
            );
        }
        self.trigger_patrol_job_with_payload(rt, id, manual, None)
    }

    fn precheck_patrol_gate_only(
        &self, rt: &KernelRuntime,
        id: &str,
        manual: bool,
        is_external_event: bool,
    ) -> Result<Option<Value>, KernelError> {
        let now = Utc::now();
        let silence_key = format!("patrol-job:{id}");
        let silenced = if is_external_event && !manual {
            rt.check_patrol_silence(&silence_key).is_some()
        } else {
            false
        };
        let (enabled, prev_active_tid, prev_last_run_at, prev_schedule) = {
            let j = rt
                .with_patrol_jobs(|jobs| jobs.get(id).cloned())
                .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
            let open_tid = rt.find_active_patrol_task_id(&j);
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
                "job": self.get_patrol_job(rt, id),
            }))),
            PatrolScheduleGateDecision::SkipSilenced => {
                let retry_after = rt.check_patrol_silence(&silence_key);
                Ok(Some(json!({
                    "ok": true,
                    "suppressed": true,
                    "reason": "patrol_silence_window_active",
                    "retryAfterSecs": retry_after,
                    "job": self.get_patrol_job(rt, id),
                })))
            }
            PatrolScheduleGateDecision::SkipAlreadyRunning => {
                let active_tid = prev_active_tid.unwrap_or_default();
                rt.with_patrol_jobs_mut(|patrol_jobs| {
                    if let Some(j) = patrol_jobs.get_mut(id) {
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
                });
                self.save_patrol_jobs(rt);
                Ok(Some(json!({
                    "ok": true,
                    "skipped": true,
                    "reason": "previous_patrol_still_running",
                    "activeTaskId": active_tid,
                    "job": self.get_patrol_job(rt, id),
                })))
            }
            PatrolScheduleGateDecision::RecoverStaleAndRun => {
                if let Some(ref stale_tid) = prev_active_tid {
                    let _removed = rt.remove_task_entry(stale_tid);
                    rt.with_patrol_jobs_mut(|patrol_jobs| {
                        if let Some(j) = patrol_jobs.get_mut(id) {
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
                    });
                }
                Ok(None)
            }
            PatrolScheduleGateDecision::RunNow => Ok(None),
        }
    }

    pub fn trigger_patrol_job_with_payload(
        &self, rt: &Arc<KernelRuntime>,
        id: &str,
        manual: bool,
        payload: Option<PatrolTriggerPayload>,
    ) -> Result<Value, KernelError> {
        let is_external_event = payload.is_some();
        if let Some(early_resp) = self.precheck_patrol_gate_only(rt, id, manual, is_external_event)? {
            return Ok(early_resp);
        }
        let maybe_script = if payload.is_none() {
            self.get_patrol_job(rt, id).and_then(|j| {
                j.script_command
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .map(|cmd| (cmd, j.script_timeout_secs, j.project_id))
            })
        } else {
            None
        };
        if let Some((script_cmd, timeout_opt, proj_id)) = maybe_script {
            let cwd = rt.find_project_cwd(&proj_id).map(PathBuf::from);
            let script_res = self.execute_patrol_script_blocking(rt, 
                &script_cmd,
                timeout_opt.unwrap_or(DEFAULT_PATROL_SCRIPT_TIMEOUT_SECS),
                cwd,
            );
            return self.finish_patrol_trigger_after_optional_script(rt, 
                id,
                manual,
                payload,
                Some((&script_cmd, script_res)),
            );
        }
        self.finish_patrol_trigger_after_optional_script(rt, id, manual, payload, None)
    }

    fn finish_patrol_trigger_after_optional_script(
        &self, rt: &Arc<KernelRuntime>,
        id: &str,
        manual: bool,
        mut payload: Option<PatrolTriggerPayload>,
        precomputed_script: Option<(&str, PrecomputedScriptResult)>,
    ) -> Result<Value, KernelError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let is_external_event = payload.is_some();
        let silence_key = format!("patrol-job:{id}");

        let (prev_ephemeral_tid, round_cursor, every_n_opt, has_script_command) =
            rt.with_patrol_jobs(|patrol_jobs| {
                let j = patrol_jobs
                    .get(id)
                    .ok_or_else(|| KernelError::Invalid(format!("patrol job not found: {id}")))?;
                Ok::<_, KernelError>((
                    j.ephemeral_last_task_id.clone(),
                    j.script_round_cursor,
                    j.active_sweep_every_n_rounds,
                    j.script_command
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty()),
                ))
            })?;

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
                    let updated_job = rt.with_patrol_jobs_mut(|patrol_jobs| {
                        let j = patrol_jobs.get_mut(id).ok_or_else(|| {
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
                        Ok::<_, KernelError>(j.clone())
                    })?;
                    self.save_patrol_jobs(rt);
                    rt.broadcast_update(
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
            if let Err(err) = rt.silence_patrol_source(
                &silence_key,
                ha_runtime::patrol_pool::DEFAULT_PATROL_SILENCE_SECS,
                "auto_post_wakeup_silence_external_event",
                "patrol-trigger-guard",
                false,
            ) {
                eprintln!("[ha-runtime][patrol_jobs] silence_patrol_source failed: {err}");
            }
        }

        // Prune previous ephemeral no-change patrol task so periodic runs stay O(1) on disk.
        if let Some(ref old_ephemeral_tid) = prev_ephemeral_tid {
            let _removed = rt.remove_task_entry(old_ephemeral_tid);
        }

        let job = rt.with_patrol_jobs_mut(|patrol_jobs| {
            let j = patrol_jobs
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
            Ok::<_, KernelError>(j.clone())
        })?;

        let mut job_with_pb = job.clone();
        if job_with_pb
            .playbook_path
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            if let Some(pb) = self.ensure_patrol_playbook_initialized(rt, &job_with_pb) {
                job_with_pb.playbook_path = Some(pb.clone());
                rt.with_patrol_jobs_mut(|patrol_jobs| {
                    if let Some(j) = patrol_jobs.get_mut(id) {
                        j.playbook_path = Some(pb);
                    }
                });
            }
        }
        let playbook_content =
            self.read_patrol_playbook(rt, &job_with_pb.project_id, &job_with_pb.id);

        let is_direct_ceo_resource_crisis = payload.is_some()
            && matches!(
                job_with_pb.script_command.as_deref().map(str::trim),
                Some("builtin:host-cluster-health") | Some("builtin:global-resource-check")
            );
        let executor_agent = if is_direct_ceo_resource_crisis {
            ha_types::DEFAULT_CEO_AGENT_KEY.to_string()
        } else {
            job_with_pb
                .runner_agent_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|rk| {
                    if ha_operators::fsm::is_patrol_agent_key(rk) {
                        ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string()
                    } else {
                        rk.to_string()
                    }
                })
                .unwrap_or_else(|| ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY.to_string())
        };

        let (patrol_provider, patrol_model) = if is_direct_ceo_resource_crisis {
            (None, None)
        } else {
            rt.patrol_subagent_defaults()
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
            vec![(pid.clone(), pid.clone(), rt.find_project_cwd(&pid))]
        } else {
            self.resolve_patrol_sweep_targets(rt, &job_with_pb)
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
                directive = if is_direct_ceo_resource_crisis {
                    format!(
                        "[单机/多机资源越阈或节点离线 · 直达全局 CEO 紧急处置 Trigger]\n- 来源：{src}\n- 严重级别：{sev}\n- 告警摘要：{sum}\n- 现场指标快照：\n```json\n{metrics_block}\n```\n\n你作为统管本机与多机集群稳定的全局 CEO（`{ceo_key}`），已被零 Token 探针事件直接唤醒，请立即执行：\n1. 可逆紧急止血先斩后奏：使用 `tool.call(name=\"cluster.stabilize\", arguments={{...}})` 检查态势（`action=\"status\"`），并按瓶颈执行可逆保护（`set_power_mode` 切 `low_power` 限流、`cleanup_runtime_temp` 清理过期内部 `.ha-tmp`、`set_node_drain` 将过载/离线节点标为排水以将新任务导向健康机器、或 `pause_workspace` 软暂停失控高负载工作区）；\n2. 严禁越界破坏：未经 `user.op(action=\"ask\")` 明确授权，严禁杀外部非 HumanAgent 进程，严禁删除用户业务源码或 git worktree；\n3. 主动向用户汇报：通过 `user.op(action=\"reply\")` 或收口回复简明告知资源异常根因、你已执行的可逆止血措施，以及若仍无法缓解需用户决策的下一步选项。"
                    )
                } else {
                    format!(
                        "[外部/聚合脚本实时告警 Trigger]\n- 来源：{src}\n- 严重级别：{sev}\n- 告警摘要：{sum}\n- 现场指标快照：\n```json\n{metrics_block}\n```\n\n请立即按以下闭环执行：\n1. 聚焦当次告警与历史基线差异：核实当前真实状态与根因，明确对比之前是否新增/恶化/变化；系统资源危机在安全护栏内优先可逆止血；\n2. 严禁停留在观察，必须落实 Action Item：更新 `patrol.update(changed=true, checkState, actionItems)` 记录并在需要工程修复时查重 `bug.search` → 登记 Bug 交对应项目交互 Agent（同项目禁建内部合成 Ticket）；\n3. 若为 P0/局势升级或跨项目全局资源危机，立即通过 `comm.send` / `ask.agent` 升级给全局 CEO（`{ceo_key}`）；\n4. 若现场现象、阈值或情况发生变化，必须在本轮自更新 `patrol.update` 软规则/Playbook 并写入增量记忆。\n\n---\n\n{directive}"
                    )
                };
            }

            let created = rt.create_task(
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
        rt.with_patrol_jobs_mut(|patrol_jobs| {
            if let Some(j) = patrol_jobs.get_mut(id) {
                j.last_task_id = Some(last_tid.clone());
                j.project_sweep_cursor = j.project_sweep_cursor.saturating_add(created_task_ids.len());
                j.updated_at = Utc::now().to_rfc3339();
            }
        });
        self.save_patrol_jobs(rt);
        rt.broadcast_update(
            "patrol.jobs_updated",
            json!({ "jobId": id, "taskId": last_tid, "taskIds": created_task_ids }),
        );
        Ok(json!({
            "ok": true,
            "job": self.get_patrol_job(rt, id),
            "taskId": last_tid,
            "taskIds": created_task_ids,
        }))
    }

    /// Synchronizes a completed/terminated patrol task back into its owning `PatrolJob`,
    /// records compact incremental `delta_log`, commits change-only stream memory, and marks
    /// unchanged runs for O(1) ephemeral cleanup. Returns `true` if `snap` belongs to a `PatrolJob`.
    pub(crate) fn on_patrol_task_turn_finalized(&self, rt: &KernelRuntime, snap: &TaskSnapshot) -> bool {
        let matching_job_id = rt.with_patrol_jobs(|patrol_jobs| {
            patrol_jobs
                .values()
                .find(|j| {
                    j.last_task_id.as_deref() == Some(snap.task_id.as_str())
                        || (snap.agent_key.as_deref()
                            == Some(ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY)
                            && snap.directive.contains(&format!("(id={})", j.id)))
                })
                .map(|j| j.id.clone())
        });
        let Some(job_id) = matching_job_id else {
            return false;
        };

        let outcome = classify_patrol_task_outcome(snap.stage, snap.status);

        let journal_path = rt.store.journal_path(&snap.task_id);
        let memory_already_committed =
            rt.store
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
            Updated { job: Box<PatrolJob>, old_ephemeral_to_prune: Option<String>, auto_memory: Option<(String, String, String)>, },
            NonTerminal,
        }

        let action = {
            let still_has_other_running = rt.has_other_active_patrol_task(&snap.task_id, &job_id);
            rt.with_patrol_jobs_mut(|patrol_jobs| {
            let Some(job) = patrol_jobs.get_mut(&job_id) else {
                return FinalizeAction::NonTerminal;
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
                    job: Box::new(job.clone()),
                    old_ephemeral_to_prune,
                    auto_memory,
                }
            }
        })
        };

        match action {
            FinalizeAction::NonTerminal => {}
            FinalizeAction::Updated {
                job,
                old_ephemeral_to_prune,
                auto_memory,
            } => {
                if let Some((pid, title, body)) = auto_memory {
                    rt.record_checkpoint_to_stream_memory(
                        &pid,
                        &snap.task_id,
                        &format!("patrol-delta-{}-{}", job.id, snap.task_id),
                        &title,
                        &body,
                    );
                }
                if let Some(old_tid) = old_ephemeral_to_prune {
                    let _removed = rt.remove_task_entry(&old_tid);
                }
                self.save_patrol_jobs(rt);
                rt.broadcast_update(
                    "patrol.jobs_updated",
                    json!({ "jobId": job.id, "taskId": snap.task_id }),
                );
            }
        }
        true
    }

    /// Builds enriched Patrol Job cards for Project Overview, CEO Global Overview,
    /// `/api/dashboard`, and `/api/ops?q=patrol.jobs`.
    pub fn project_patrol_jobs_for_overview(&self, rt: &KernelRuntime, project_id: Option<&str>) -> Vec<Value> {
        let now_epoch = Utc::now().timestamp();
        let jobs = self.list_patrol_jobs(rt, project_id);
        let (active_ids, proj_names) = {
            let mut names = std::collections::HashMap::<String, String>::new();
            for (pid, pname, _) in rt.list_workspace_projects_for_patrol() {
                names.insert(pid, pname);
            }
            let active = rt.active_task_ids_snapshot();
            (active, names)
        };

        let mut cards: Vec<(u8, String, Value)> = jobs
            .into_iter()
            .map(|job| {
                let is_live_running = job
                    .last_task_id
                    .as_deref()
                    .is_some_and(|tid| active_ids.contains(tid))
                    || job.last_status.as_deref() == Some("running")
                        && job
                            .last_task_id
                            .as_deref()
                            .is_some_and(|tid| rt.is_task_live_running_for_patrol(tid));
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
                        self.patrol_playbook_path(rt, &job.project_id, &job.id)
                            .display()
                            .to_string()
                    });
                let playbook_content = self
                    .read_patrol_playbook(rt, &job.project_id, &job.id)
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
        &self, rt: &Arc<KernelRuntime>,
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
            .filter(|jid| self.get_patrol_job(rt, jid).is_some())
            .map(ToString::to_string)
            .or_else(|| {
                let jobs = self.list_patrol_jobs(rt, Some(pid));
                ha_operators::subjects::s7_patrol_telemetry::select_patrol_event_job(&jobs, pid)
            });
        if let Some(jid) = target_job_id {
            return self.trigger_patrol_job_with_payload(rt, &jid, false, Some(payload));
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
        let created = rt.create_task(
            TaskCreateInput {
                title: format!("[巡检接收] {summary}"),
                directive,
                workspace_cwd: rt.find_project_cwd(pid),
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
    pub fn enqueue_legacy_project_patrol_triage_for_ceo(&self, rt: &Arc<KernelRuntime>) -> usize {
        let untriaged: Vec<PatrolJob> = rt.with_patrol_jobs(|patrol_jobs| {
            patrol_jobs
                .values()
                .filter(|j| !ha_types::is_global_project(&j.project_id) && !j.legacy_scope_triaged)
                .cloned()
                .collect()
        });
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
        if let Err(err) = rt.enqueue_inbox_item(ha_runtime::inbox::InboxEnqueueInput {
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
        }) {
            eprintln!("[ha-runtime][patrol_jobs] enqueue_inbox_item failed: {err}");
        }
        if let Err(err) = rt.send_agent_comm(
            "framework-patrol-governance",
            ha_types::DEFAULT_CEO_AGENT_KEY,
            "[启动巡检归口分流] 发现历史项目级巡检任务待归口",
            &summary,
        ) {
            eprintln!("[ha-runtime][patrol_jobs] send_agent_comm failed: {err}");
        }
        untriaged.len()
    }

    pub(crate) fn restore_and_spawn_patrol_jobs(&self, rt: &Arc<KernelRuntime>) {
        if !rt.mark_patrol_jobs_started_once() {
            return;
        }
        let mut restored_jobs: Vec<PatrolJob> = Vec::new();
        let mut migrated_dirty = false;
        if let Ok(Some(jobs)) = self.patrol_jobs_table(rt).read_optional() {
            let now = Utc::now();
            rt.with_patrol_jobs_mut(|patrol_jobs| {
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
                                && ha_operators::fsm::is_patrol_agent_key(rk) =>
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
                    patrol_jobs.insert(j.id.clone(), j);
                }
            });
        }
        for job in &restored_jobs {
            if job
                .playbook_path
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            {
                if let Some(pb_path) = self.ensure_patrol_playbook_initialized(rt, job) {
                    rt.with_patrol_jobs_mut(|patrol_jobs| {
                        if let Some(entry) = patrol_jobs.get_mut(&job.id) {
                            entry.playbook_path = Some(pb_path);
                            migrated_dirty = true;
                        }
                    });
                }
            }
        }
        if migrated_dirty {
            self.save_patrol_jobs(rt);
        }
        let _triaged_count = self.enqueue_legacy_project_patrol_triage_for_ceo(rt);

        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt_bg = Arc::clone(rt);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(15));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if rt_bg.get_startup_inference_gate().paused {
                    continue;
                }
                let now = Utc::now();
                let due_ids: Vec<String> = rt_bg.with_patrol_jobs(|patrol_jobs| {
                    patrol_jobs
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
                });
                if rt_bg.should_pause_background_patrols() {
                    continue;
                }
                for jid in due_ids {
                    if let Err(err) = DefaultPatrolPlugin
                        .trigger_patrol_job_async(&rt_bg, &jid, false)
                        .await
                    {
                        eprintln!("[ha-runtime][patrol_jobs] trigger_patrol_job_async failed: {err}");
                    }
                }
            }
        });
    }
}



impl PatrolPlugin for DefaultPatrolPlugin {
    fn id(&self) -> &'static str {
        "patrol_jobs"
    }

    fn patrol_playbook_path(&self, rt: &KernelRuntime, project_id: &str, job_id: &str) -> PathBuf {
        self.patrol_playbook_path(rt, project_id, job_id)
    }

    fn read_patrol_playbook(
        &self,
        rt: &KernelRuntime,
        project_id: &str,
        job_id: &str,
    ) -> Option<String> {
        self.read_patrol_playbook(rt, project_id, job_id)
    }

    fn write_patrol_playbook(
        &self,
        rt: &KernelRuntime,
        project_id: &str,
        job_id: &str,
        content: &str,
    ) -> Result<PathBuf, KernelError> {
        self.write_patrol_playbook(rt, project_id, job_id, content)
    }

    fn list_patrol_jobs(&self, rt: &KernelRuntime, project_id: Option<&str>) -> Vec<PatrolJob> {
        self.list_patrol_jobs(rt, project_id)
    }

    fn get_patrol_job(&self, rt: &KernelRuntime, id: &str) -> Option<PatrolJob> {
        self.get_patrol_job(rt, id)
    }

    fn create_patrol_job(
        &self,
        rt: &KernelRuntime,
        params: CreatePatrolJobParams,
    ) -> Result<PatrolJob, KernelError> {
        self.create_patrol_job(rt, params)
    }

    fn update_patrol_job(
        &self,
        rt: &KernelRuntime,
        id: &str,
        params: UpdatePatrolJobParams,
    ) -> Result<PatrolJob, KernelError> {
        self.update_patrol_job(rt, id, params)
    }

    fn reclassify_patrol_job(
        &self,
        rt: &Arc<KernelRuntime>,
        id: &str,
        mode: &str,
        params: UpdatePatrolJobParams,
    ) -> Result<Value, KernelError> {
        self.reclassify_patrol_job(rt, id, mode, params)
    }

    fn delete_patrol_job(&self, rt: &KernelRuntime, id: &str) -> Result<bool, KernelError> {
        self.delete_patrol_job(rt, id)
    }

    fn run_builtin_host_cluster_health_probe(&self, rt: &KernelRuntime) -> (i32, String, String) {
        self.run_builtin_host_cluster_health_probe(rt)
    }

    fn trigger_patrol_job_async<'a>(
        &'a self,
        rt: &'a Arc<KernelRuntime>,
        id: &'a str,
        manual: bool,
    ) -> PluginFuture<'a, Result<Value, KernelError>> {
        Box::pin(self.trigger_patrol_job_async(rt, id, manual))
    }

    fn trigger_patrol_job_with_payload(
        &self,
        rt: &Arc<KernelRuntime>,
        id: &str,
        manual: bool,
        payload: Option<PatrolTriggerPayload>,
    ) -> Result<Value, KernelError> {
        self.trigger_patrol_job_with_payload(rt, id, manual, payload)
    }

    fn on_patrol_task_turn_finalized(&self, rt: &KernelRuntime, snap: &TaskSnapshot) -> bool {
        self.on_patrol_task_turn_finalized(rt, snap)
    }

    fn project_patrol_jobs_for_overview(
        &self,
        rt: &KernelRuntime,
        project_id: Option<&str>,
    ) -> Vec<Value> {
        self.project_patrol_jobs_for_overview(rt, project_id)
    }

    fn receive_project_patrol_event(
        &self,
        rt: &Arc<KernelRuntime>,
        project_id: &str,
        job_id: Option<&str>,
        payload: PatrolTriggerPayload,
    ) -> Result<Value, KernelError> {
        self.receive_project_patrol_event(rt, project_id, job_id, payload)
    }

    fn enqueue_legacy_project_patrol_triage_for_ceo(&self, rt: &Arc<KernelRuntime>) -> usize {
        self.enqueue_legacy_project_patrol_triage_for_ceo(rt)
    }

    fn restore_and_spawn_patrol_jobs(&self, rt: &Arc<KernelRuntime>) {
        self.restore_and_spawn_patrol_jobs(rt);
    }
}
