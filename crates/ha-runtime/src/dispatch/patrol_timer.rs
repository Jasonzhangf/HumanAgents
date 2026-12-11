use crate::KernelRuntime;
use ha_types::{TaskSnapshot, ToolCall};
use serde_json::json;
use std::sync::Arc;

impl KernelRuntime {
    pub(super) async fn handle_patrol_timer_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
    ) -> Option<ha_types::ToolResult> {
        let ok = |out: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: true,
            output: out,
            semantic: None,
        };
        let err = |msg: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: false,
            output: msg,
            semantic: None,
        };
        match call.name.as_str() {
            "timer.schedule" => {
                let delay_secs = call
                    .arguments
                    .get("delaySecs")
                    .or_else(|| call.arguments.get("delay_secs"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(180);
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("定时唤醒复查");
                let target_tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .or_else(|| Some(task_id.to_string()));
                let rec = self.schedule_timer(holder, target_tid, delay_secs, reason);
                Some(ok(json!(rec).to_string()))
            }
            "patrol.status" => {
                let subs = self.list_patrol_subscriptions();
                let report = self.inspect_task_anomalies();
                let silences = self.list_patrol_silences();
                let pool_count = self.list_patrol_event_pool(None).len();
                let own_pid = snap
                    .project_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        let p = ha_types::project_id_from_agent_key(holder);
                        if p.is_empty() { ha_types::DEFAULT_GLOBAL_PROJECT_ID } else { p }
                    });
                Some(ok(json!({
                    "patrolInboxAddress": ha_types::default_patrol_agent_for_project(own_pid),
                    "patrolReceiveUrl": format!("/api/patrol/{own_pid}/receive"),
                    "subscriptions": subs,
                    "anomalyReport": report,
                    "silences": silences,
                    "eventPoolCount": pool_count,
                }).to_string()))
            }
            "patrol.silence" => {
                let source_id = call
                    .arguments
                    .get("sourceId")
                    .or_else(|| call.arguments.get("jobId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let duration_secs = call
                    .arguments
                    .get("durationSecs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(crate::patrol_pool::DEFAULT_PATROL_SILENCE_SECS);
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("agent_post_wakeup_silence");
                match self.silence_patrol_source(source_id, duration_secs, reason, holder, false) {
                    Ok(entry) => Some(ok(json!({ "ok": true, "silence": entry }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "patrol.subscribe" => {
                let interval_secs = call
                    .arguments
                    .get("intervalSecs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(120);
                let task_ids = call
                    .arguments
                    .get("taskIds")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
                    .unwrap_or_default();
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("监控派发子任务状态");
                let sub = self.subscribe_patrol(holder, interval_secs, task_ids, reason);
                Some(ok(json!(sub).to_string()))
            }
            "patrol.unsubscribe" => {
                let sid = call
                    .arguments
                    .get("subscriptionId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let removed = self.unsubscribe_patrol(sid);
                Some(ok(json!({ "ok": removed, "subscriptionId": sid }).to_string()))
            }
            "patrol.create" => {
                let title = call.arguments.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let description = call.arguments.get("description").and_then(|v| v.as_str()).unwrap_or("");
                let check_prompt = call.arguments.get("checkPrompt").and_then(|v| v.as_str()).unwrap_or("");
                let caller_policy =
                    ha_operators::fsm::lookup_role_policy_for_key(holder, None, false);
                let caller_pid = snap
                    .project_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        let p = ha_types::project_id_from_agent_key(holder);
                        if p.is_empty() { ha_types::DEFAULT_GLOBAL_PROJECT_ID } else { p }
                    });
                let requested_pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if !caller_policy.can_manage_global_workspace {
                    if let Some(req_pid) = requested_pid {
                        if req_pid != caller_pid {
                            return Some(err(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                                &format!("项目巡检隔离：显式 Agent 只能开启/管理本项目的巡检系统（{caller_pid}），禁止跨项目操作 `{req_pid}`。"),
                            )));
                        }
                    }
                }
                let project_id = if caller_policy.can_manage_global_workspace {
                    requested_pid.unwrap_or(caller_pid).to_string()
                } else {
                    caller_pid.to_string()
                };
                let deliver_to = call
                    .arguments
                    .get("deliverToAgentKey")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                let runner_agent_key = crate::patrol_jobs::resolve_patrol_runner_from_args(
                    &project_id,
                    call.arguments.get("runnerAgentKey").and_then(|v| v.as_str()),
                    call.arguments.get("independentPatrolAgent").and_then(|v| v.as_bool()),
                );
                let enabled = call.arguments.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                let args_val = serde_json::to_value(&call.arguments).unwrap_or_default();
                match crate::patrol_jobs::parse_schedule_from_json(&args_val) {
                    Ok(schedule) => match self.create_patrol_job(crate::patrol_jobs::CreatePatrolJobParams {
                        project_id: project_id.clone(),
                        title: title.to_string(),
                        description: description.to_string(),
                        check_prompt: check_prompt.to_string(),
                        schedule,
                        deliver_to_agent_key: deliver_to,
                        runner_agent_key,
                        created_by_agent: holder.to_string(),
                        enabled,
                    }) {
                        Ok(job) => Some(ok(json!({
                            "ok": true,
                            "patrolInboxAddress": job.inbox_address,
                            "patrolReceiveUrl": format!("/api/patrol/{}/receive", job.project_id),
                            "job": job,
                        }).to_string())),
                        Err(e) => Some(err(e.to_string())),
                    },
                    Err(e) => Some(err(e)),
                }
            }
            "patrol.list" => {
                let caller_policy =
                    ha_operators::fsm::lookup_role_policy_for_key(holder, None, false);
                let caller_pid = snap.project_id.as_deref().unwrap_or_else(|| {
                    let p = ha_types::project_id_from_agent_key(holder);
                    if p.is_empty() { ha_types::DEFAULT_GLOBAL_PROJECT_ID } else { p }
                });
                let pid = if caller_policy.can_manage_global_workspace {
                    call.arguments
                        .get("projectId")
                        .and_then(|v| v.as_str())
                        .or(snap.project_id.as_deref())
                } else {
                    Some(caller_pid)
                };
                let jobs = self.list_patrol_jobs(pid);
                let eff_pid = pid.unwrap_or(caller_pid);
                Some(ok(json!({
                    "ok": true,
                    "patrolInboxAddress": ha_types::default_patrol_agent_for_project(eff_pid),
                    "patrolReceiveUrl": format!("/api/patrol/{eff_pid}/receive"),
                    "jobs": jobs,
                }).to_string()))
            }
            "patrol.update" => {
                let jid = call.arguments.get("jobId").and_then(|v| v.as_str()).unwrap_or("");
                let existing_job = self.get_patrol_job(jid);
                let caller_policy =
                    ha_operators::fsm::lookup_role_policy_for_key(holder, None, false);
                let caller_pid = snap.project_id.as_deref().unwrap_or_else(|| {
                    let p = ha_types::project_id_from_agent_key(holder);
                    if p.is_empty() { ha_types::DEFAULT_GLOBAL_PROJECT_ID } else { p }
                });
                if !caller_policy.can_manage_global_workspace {
                    if let Some(ref ej) = existing_job {
                        if ej.project_id != caller_pid {
                            return Some(err(ha_operators::fsm::format_agent_error(
                                ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                                &format!("项目巡检隔离：禁止修改其他项目（{}）的巡检任务 `{jid}`。", ej.project_id),
                            )));
                        }
                    }
                }
                let has_schedule_field = call.arguments.get("scheduleKind").is_some()
                    || call.arguments.get("intervalMinutes").is_some()
                    || call.arguments.get("timeOfDay").is_some()
                    || call.arguments.get("weekdays").is_some()
                    || call.arguments.get("timezone").is_some()
                    || call.arguments.get("schedule").is_some();
                let schedule_opt = if has_schedule_field {
                    let args_val = serde_json::to_value(&call.arguments).unwrap_or_default();
                    match crate::patrol_jobs::parse_schedule_from_json(&args_val) {
                        Ok(s) => Some(s),
                        Err(e) => return Some(err(e)),
                    }
                } else {
                    None
                };
                let existing_pid = existing_job
                    .map(|j| j.project_id)
                    .unwrap_or_else(|| caller_pid.to_string());
                let runner_agent_key = crate::patrol_jobs::resolve_patrol_runner_from_args(
                    &existing_pid,
                    call.arguments.get("runnerAgentKey").and_then(|v| v.as_str()),
                    call.arguments.get("independentPatrolAgent").and_then(|v| v.as_bool()),
                );
                let check_state = call
                    .arguments
                    .get("checkState")
                    .and_then(|v| serde_json::from_value::<ha_types::PatrolCheckState>(v.clone()).ok());
                let action_items = call
                    .arguments
                    .get("actionItems")
                    .and_then(|v| serde_json::from_value::<Vec<ha_types::PatrolActionItem>>(v.clone()).ok());
                match self.update_patrol_job(
                    jid,
                    crate::patrol_jobs::UpdatePatrolJobParams {
                        title: call.arguments.get("title").and_then(|v| v.as_str()).map(ToString::to_string),
                        description: call.arguments.get("description").and_then(|v| v.as_str()).map(ToString::to_string),
                        check_prompt: call.arguments.get("checkPrompt").and_then(|v| v.as_str()).map(ToString::to_string),
                        schedule: schedule_opt,
                        deliver_to_agent_key: call.arguments.get("deliverToAgentKey").and_then(|v| v.as_str()).map(ToString::to_string),
                        runner_agent_key,
                        enabled: call.arguments.get("enabled").and_then(|v| v.as_bool()),
                        check_state,
                        action_items,
                    },
                ) {
                    Ok(job) => Some(ok(json!({ "ok": true, "job": job }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "patrol.delete" => {
                let jid = call.arguments.get("jobId").and_then(|v| v.as_str()).unwrap_or("");
                match self.delete_patrol_job(jid) {
                    Ok(_) => Some(ok(json!({ "ok": true, "deletedJobId": jid }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "patrol.trigger" => {
                let jid = call.arguments.get("jobId").and_then(|v| v.as_str()).unwrap_or("");
                match self.trigger_patrol_job(jid, true) {
                    Ok(v) => Some(ok(v.to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            _ => None,
        }
    }
}
