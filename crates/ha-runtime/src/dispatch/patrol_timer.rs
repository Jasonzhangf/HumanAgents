use super::{ok_json, KernelToolCtx};
use serde_json::json;

pub(super) fn op_timer_schedule(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let delay_secs = ctx
        .args
        .alias_u64(&["delaySecs", "delay_secs"])
        .unwrap_or(180);
    let reason = ctx.args.str_or("reason", "定时唤醒复查");
    let target_tid = ctx
        .args
        .str("taskId")
        .map(String::from)
        .or_else(|| Some(ctx.task_id.to_string()));
    ok_json(
        ctx.rt
            .schedule_timer(ctx.holder, target_tid, delay_secs, reason),
    )
}

pub(super) fn op_patrol_status(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let own_pid = ctx.caller_project_id();
    ok_json(json!({
        "patrolInboxAddress": ha_types::default_patrol_agent_for_project(own_pid),
        "patrolReceiveUrl": format!("/api/patrol/{own_pid}/receive"),
        "subscriptions": ctx.rt.list_patrol_subscriptions(),
        "anomalyReport": ctx.rt.inspect_task_anomalies(),
        "silences": ctx.rt.list_patrol_silences(),
        "eventPoolCount": ctx.rt.list_patrol_event_pool(None).len(),
    }))
}

pub(super) fn op_patrol_silence(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let source_id = ctx.args.alias_str(&["sourceId", "jobId"]).unwrap_or("");
    let duration_secs = ctx.args.u64_or(
        "durationSecs",
        crate::patrol_pool::DEFAULT_PATROL_SILENCE_SECS,
    );
    let reason = ctx.args.str_or("reason", "agent_post_wakeup_silence");
    let entry = ctx
        .rt
        .silence_patrol_source(source_id, duration_secs, reason, ctx.holder, false)
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "ok": true, "silence": entry }))
}

pub(super) fn op_patrol_subscribe(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let interval_secs = ctx.args.u64_or("intervalSecs", 120);
    let task_ids = ctx.args.str_vec("taskIds");
    let reason = ctx.args.str_or("reason", "监控派发子任务状态");
    ok_json(
        ctx.rt
            .subscribe_patrol(ctx.holder, interval_secs, task_ids, reason),
    )
}

pub(super) fn op_patrol_unsubscribe(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let sid = ctx.args.str_or("subscriptionId", "");
    ok_json(json!({ "ok": ctx.rt.unsubscribe_patrol(sid), "subscriptionId": sid }))
}

pub(super) fn op_patrol_create(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, None, false);
    let caller_pid = ctx.caller_project_id();
    let requested_pid = ctx.args.trimmed("projectId");
    if !caller_policy.can_manage_global_workspace {
        if let Some(req_pid) = requested_pid.filter(|p| *p != caller_pid) {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                &format!("项目巡检隔离：显式 Agent 只能开启/管理本项目的巡检系统（{caller_pid}），禁止跨项目操作 `{req_pid}`。"),
            ));
        }
    }
    let project_id = if caller_policy.can_manage_global_workspace {
        requested_pid.unwrap_or(caller_pid).to_string()
    } else {
        caller_pid.to_string()
    };
    let runner_agent_key = crate::patrol_jobs::resolve_patrol_runner_from_args(
        &project_id,
        ctx.args.str("runnerAgentKey"),
        ctx.args.bool("independentPatrolAgent"),
    );
    let schedule = crate::patrol_jobs::parse_schedule_from_json(&ctx.args.to_value())?;
    let job = ctx
        .rt
        .create_patrol_job(crate::patrol_jobs::CreatePatrolJobParams {
            project_id: project_id.clone(),
            title: ctx.args.str_or("title", "").to_string(),
            description: ctx.args.str_or("description", "").to_string(),
            check_prompt: ctx.args.str_or("checkPrompt", "").to_string(),
            schedule,
            deliver_to_agent_key: ctx.args.str("deliverToAgentKey").map(String::from),
            runner_agent_key,
            created_by_agent: ctx.holder.to_string(),
            enabled: ctx.args.bool_or("enabled", true),
        })
        .map_err(|e| e.to_string())?;
    ok_json(json!({
        "ok": true,
        "patrolInboxAddress": job.inbox_address,
        "patrolReceiveUrl": format!("/api/patrol/{}/receive", job.project_id),
        "job": job,
    }))
}

pub(super) fn op_patrol_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, None, false);
    let caller_pid = ctx.caller_project_id();
    let pid = if caller_policy.can_manage_global_workspace {
        ctx.args.str("projectId").or(ctx.snap.project_id.as_deref())
    } else {
        Some(caller_pid)
    };
    let eff_pid = pid.unwrap_or(caller_pid);
    ok_json(json!({
        "ok": true,
        "patrolInboxAddress": ha_types::default_patrol_agent_for_project(eff_pid),
        "patrolReceiveUrl": format!("/api/patrol/{eff_pid}/receive"),
        "jobs": ctx.rt.list_patrol_jobs(pid),
    }))
}

pub(super) fn op_patrol_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.str_or("jobId", "");
    let existing_job = ctx.rt.get_patrol_job(jid);
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, None, false);
    let caller_pid = ctx.caller_project_id();
    if !caller_policy.can_manage_global_workspace {
        if let Some(ref ej) = existing_job.as_ref().filter(|j| j.project_id != caller_pid) {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::CrossProjectAccessDenied,
                &format!(
                    "项目巡检隔离：禁止修改其他项目（{}）的巡检任务 `{jid}`。",
                    ej.project_id
                ),
            ));
        }
    }
    let schedule = if ctx.args.has_any(&[
        "scheduleKind",
        "intervalMinutes",
        "timeOfDay",
        "weekdays",
        "timezone",
        "schedule",
    ]) {
        Some(crate::patrol_jobs::parse_schedule_from_json(
            &ctx.args.to_value(),
        )?)
    } else {
        None
    };
    let existing_pid = existing_job
        .map(|j| j.project_id)
        .unwrap_or_else(|| caller_pid.to_string());
    let runner_agent_key = if ctx.args.has_any(&["runnerAgentKey", "independentPatrolAgent"]) {
        crate::patrol_jobs::resolve_patrol_runner_from_args(
            &existing_pid,
            ctx.args.str("runnerAgentKey"),
            ctx.args.bool("independentPatrolAgent"),
        )
    } else {
        None
    };
    let job = ctx
        .rt
        .update_patrol_job(
            jid,
            crate::patrol_jobs::UpdatePatrolJobParams {
                title: ctx.args.str("title").map(String::from),
                description: ctx.args.str("description").map(String::from),
                check_prompt: ctx.args.str("checkPrompt").map(String::from),
                schedule,
                deliver_to_agent_key: ctx.args.str("deliverToAgentKey").map(String::from),
                runner_agent_key,
                enabled: ctx.args.bool("enabled"),
                check_state: ctx.args.parse("checkState"),
                action_items: ctx.args.parse("actionItems"),
                changed: ctx.args.bool("changed"),
                delta_summary: ctx.args.str("deltaSummary").map(String::from),
                playbook_content: ctx.args.str("playbookContent").map(String::from),
            },
        )
        .map_err(|e| e.to_string())?;
    ok_json(json!({ "ok": true, "job": job }))
}

pub(super) fn op_patrol_delete(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.str_or("jobId", "");
    ctx.rt.delete_patrol_job(jid).map_err(|e| e.to_string())?;
    ok_json(json!({ "ok": true, "deletedJobId": jid }))
}

pub(super) fn op_patrol_trigger(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.str_or("jobId", "");
    ctx.rt
        .trigger_patrol_job(jid, true)
        .map(|v| v.to_string())
        .map_err(|e| e.to_string())
}
