use super::{err_outcome, ok_payload, ok_text, DispatchArgsExt, KernelToolCtx};
use ha_operators::fsm::AgentErrorCode;
use ha_operators::tool_action_tables::{
    is_recurring_schedule_kind, resolve_timer_schedule_action, TimerScheduleAction,
};
use serde_json::json;

fn patrol_singleton_denied(can_manage_global_workspace: bool) -> bool {
    ha_operators::patrol_op::evaluate_patrol_scope_admission(
        ha_operators::patrol_op::PatrolScopeAdmissionFacts {
            can_manage_global_workspace,
            requested_non_caller_project: None,
        },
    ) == ha_operators::patrol_op::PatrolScopeAdmissionDecision::DenyGlobalPatrolSingleton
}

pub(super) fn op_timer_schedule(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let route = resolve_timer_schedule_action(ctx.args.trimmed("action"))?;
    let required_arg = if route.required_arg_aliases.is_empty() {
        None
    } else {
        Some(ctx.args.opt_str_any(route.required_arg_aliases).ok_or_else(|| {
            route
                .missing_arg_error
                .expect("action rows with required args must declare missing_arg_error")
                .to_string()
        })?)
    };
    let role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
    let is_orchestrator = matches!(
        role,
        ha_types::ConsoleAgentRole::Ceo
            | ha_types::ConsoleAgentRole::Explicit
            | ha_types::ConsoleAgentRole::Implicit
            | ha_types::ConsoleAgentRole::Patrol
    ) && ctx.snap.subagent_role.is_none();

    match route.action {
        TimerScheduleAction::List => {
            let timers = if is_orchestrator {
                let pid = ctx
                    .args
                    .trimmed("projectId")
                    .or_else(|| Some(ctx.caller_project_id()));
                ctx.rt.list_pending_timers(pid, None)
            } else {
                ctx.rt
                    .list_pending_timers(Some(ctx.caller_project_id()), None)
                    .into_iter()
                    .filter(|t| t.task_id.as_deref() == Some(ctx.task_id))
                    .collect()
            };
            ok_payload(json!({ "ok": true, "timers": timers }))
        }
        TimerScheduleAction::Cancel => {
            let timer_id =
                required_arg.expect("cancel action table row declares required timerId aliases");
            let removed = if is_orchestrator {
                ctx.rt.cancel_timer_by_id(timer_id)
            } else {
                ctx.rt
                    .cancel_timer_for_task_owner(timer_id, ctx.task_id)
                    .map_err(|msg| {
                        ha_operators::fsm::format_agent_error(
                            AgentErrorCode::RoleToolNotAllowed,
                            &msg,
                        )
                    })?
            };
            ok_payload(json!({ "ok": removed, "timerId": timer_id }))
        }
        TimerScheduleAction::Schedule => {
            let is_recurring = ctx.args.bool_or("recurring", false)
                || is_recurring_schedule_kind(ctx.args.trimmed("scheduleKind"));
            let requested_other_task = ctx
                .args
                .trimmed("taskId")
                .is_some_and(|tid| tid != ctx.task_id);
            match ha_operators::patrol_op::evaluate_timer_caller_admission(
                ha_operators::patrol_op::TimerCallerAdmissionFacts {
                    is_orchestrator,
                    is_recurring,
                    requests_other_task: requested_other_task,
                },
            ) {
                ha_operators::patrol_op::TimerCallerAdmissionDecision::DenyRecurringForNonOrchestrator => {
                    return err_outcome(
                        AgentErrorCode::RoleToolNotAllowed,
                        "周期定时任务仅限编排/交互角色（CEO/Explicit/Implicit/Patrol）创建；当前角色仅可为本任务创建一次性延迟唤醒 timer（scheduleKind=\"once\"）。",
                    );
                }
                ha_operators::patrol_op::TimerCallerAdmissionDecision::DenyCrossTaskForNonOrchestrator => {
                    return err_outcome(
                        AgentErrorCode::RoleToolNotAllowed,
                        "当前角色仅可为自身任务创建一次性定时唤醒，禁止指定其他 taskId。",
                    );
                }
                ha_operators::patrol_op::TimerCallerAdmissionDecision::AllowOwnTaskOneShot => {
                    let delay_secs = ctx
                        .args
                        .alias_u64(&["delaySecs", "delay_secs"])
                        .unwrap_or(180);
                    let reason = ctx.args.str_or("reason", "定时唤醒复查");
                    return ok_payload(ctx.rt.schedule_timer(
                        ctx.holder,
                        Some(ctx.task_id.to_string()),
                        delay_secs,
                        reason,
                    ));
                }
                ha_operators::patrol_op::TimerCallerAdmissionDecision::AllowOrchestrator => {}
            }
            if is_recurring {
                let schedule =
                    crate::patrol_jobs::parse_schedule_from_json(&ctx.args.to_value())?;
                let caller_pid = ctx.caller_project_id();
                let caller_policy =
                    ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, ctx.snap.policy_subagent_role(), false);
                let requested_pid = ctx.args.trimmed("projectId");
                let requested_non_caller = Some(requested_pid.is_some_and(|p| p != caller_pid));
                match ha_operators::patrol_op::evaluate_patrol_scope_admission(
                    ha_operators::patrol_op::PatrolScopeAdmissionFacts {
                        can_manage_global_workspace: caller_policy.can_manage_global_workspace,
                        requested_non_caller_project: requested_non_caller,
                    },
                ) {
                    ha_operators::patrol_op::PatrolScopeAdmissionDecision::Allow => {}
                    ha_operators::patrol_op::PatrolScopeAdmissionDecision::DenyCrossProjectTimer => {
                        let req_pid = requested_pid.unwrap_or_default();
                        return err_outcome(
                            AgentErrorCode::CrossProjectAccessDenied,
                            &format!(
                                "单项目定时任务隔离：当前 Agent 仅能在本项目（{caller_pid}）下创建周期定时任务，禁止跨项目指定 `{req_pid}`。"
                            ),
                        );
                    }
                    ha_operators::patrol_op::PatrolScopeAdmissionDecision::DenyGlobalPatrolSingleton => {
                        return err_outcome(
                            AgentErrorCode::CrossProjectAccessDenied,
                            "全局巡检单例不允许通过 timer.schedule 创建。",
                        );
                    }
                }
                let target_pid = requested_pid.unwrap_or(caller_pid).to_string();
                let holder = ctx
                    .args
                    .trimmed("deliverToAgentKey")
                    .map(ToString::to_string)
                    .unwrap_or_else(|| {
                        if ha_types::is_global_project(&target_pid) {
                            ctx.holder.to_string()
                        } else {
                            ha_operators::patrol_op::default_deliver_to_agent(&target_pid)
                        }
                    });
                let title = ctx.args.trimmed("title").map(ToString::to_string);
                let reason = ctx.args.str_or("reason", "项目周期定时任务");
                let rec = ctx
                    .rt
                    .schedule_recurring_timer(&holder, Some(target_pid), title, reason, schedule)
                    .map_err(|e| e.to_string())?;
                return ok_payload(rec);
            }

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
            ok_payload(
                ctx.rt
                    .schedule_timer(ctx.holder, target_tid, delay_secs, reason),
            )
        }
    }
}

pub(super) fn op_patrol_status(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let own_pid = ctx.caller_project_id();
    ok_payload(json!({
        "patrolInboxAddress": ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY,
        "patrolReceiveUrl": format!("/api/patrol/{own_pid}/receive"),
        "subscriptions": ctx.rt.list_patrol_subscriptions(),
        "anomalyReport": ctx.rt.diagnose_task_anomalies_readonly(),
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
    ok_payload(json!({ "ok": true, "silence": entry }))
}

pub(super) fn op_patrol_subscribe(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let interval_secs = ctx.args.u64_or("intervalSecs", 120);
    let task_ids = ctx.args.opt_str_vec("taskIds");
    let reason = ctx.args.str_or("reason", "监控派发子任务状态");
    ok_payload(
        ctx.rt
            .subscribe_patrol(ctx.holder, interval_secs, task_ids, reason),
    )
}

pub(super) fn op_patrol_unsubscribe(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let sid = ctx.args.str_or("subscriptionId", "");
    ok_payload(json!({ "ok": ctx.rt.unsubscribe_patrol(sid), "subscriptionId": sid }))
}

pub(super) fn op_patrol_create(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, ctx.snap.policy_subagent_role(), false);
    if patrol_singleton_denied(caller_policy.can_manage_global_workspace) {
        return err_outcome(
            AgentErrorCode::CrossProjectAccessDenied,
            "巡检任务为全局持久化单例（global:patrol），禁止单个项目自行开启独立巡检任务。单项目的周期/定时业务请改用 `timer.schedule(scheduleKind=\"interval\"|\"daily\", title=..., reason=...)`；若确需纳入全局巡检（如跨机/资源/签到聚合巡检），请通过 `swarm.send(toAgentKey=\"global:ceo\", ...)` 交由全局 CEO 统一配置。",
        );
    }
    let mut target_project_ids = ctx.args.opt_str_vec("targetProjectIds");
    if let Some(req_pid) = ctx
        .args
        .trimmed("projectId")
        .filter(|p| !ha_types::is_global_project(p))
    {
        if !target_project_ids.iter().any(|t| t == req_pid) {
            target_project_ids.push(req_pid.to_string());
        }
    }
    let project_id = ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string();
    let runner_agent_key = crate::patrol_jobs::resolve_patrol_runner_from_args(
        &project_id,
        ctx.args.str("runnerAgentKey"),
        ctx.args.bool("independentPatrolAgent"),
    );
    let schedule = crate::patrol_jobs::parse_schedule_from_json(&ctx.args.to_value())?;
    let active_sweep_every_n_rounds = ctx
        .args
        .u64("activeSweepEveryNRounds")
        .and_then(|n| u32::try_from(n).ok());
    let job = ctx
        .rt
        .create_patrol_job(crate::patrol_jobs::CreatePatrolJobParams {
            project_id,
            target_project_ids,
            title: ctx.args.str_or("title", "").to_string(),
            description: ctx.args.str_or("description", "").to_string(),
            check_prompt: ctx.args.str_or("checkPrompt", "").to_string(),
            schedule,
            script_command: ctx.args.trimmed("scriptCommand").map(String::from),
            script_timeout_secs: ctx.args.u64("scriptTimeoutSecs"),
            active_sweep_every_n_rounds,
            legacy_scope_triaged: Some(true),
            deliver_to_agent_key: ctx.args.str("deliverToAgentKey").map(String::from),
            runner_agent_key,
            created_by_agent: ctx.holder.to_string(),
            enabled: ctx.args.bool_or("enabled", true),
        })
        .map_err(|e| e.to_string())?;
    ok_payload(json!({
        "ok": true,
        "patrolInboxAddress": job.inbox_address,
        "patrolReceiveUrl": format!("/api/patrol/{}/receive", job.project_id),
        "job": job,
    }))
}

pub(super) fn op_patrol_list(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, ctx.snap.policy_subagent_role(), false);
    let caller_pid = ctx.caller_project_id();
    let pid = if caller_policy.can_manage_all_patrol_jobs {
        ctx.args.str("projectId")
    } else {
        Some(caller_pid)
    };
    let eff_pid = pid.unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
    ok_payload(json!({
        "ok": true,
        "patrolInboxAddress": ha_types::DEFAULT_GLOBAL_PATROL_AGENT_KEY,
        "patrolReceiveUrl": format!("/api/patrol/{eff_pid}/receive"),
        "jobs": ctx.rt.list_patrol_jobs(pid),
    }))
}

pub(super) fn op_patrol_update(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.str_or("jobId", "");
    let existing_job = ctx.rt.get_patrol_job(jid);
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, ctx.snap.policy_subagent_role(), false);
    let caller_pid = ctx.caller_project_id();
    let can_manage_any_patrol = caller_policy.can_manage_all_patrol_jobs;
    if !can_manage_any_patrol {
        if let Some(ej) = existing_job.as_ref().filter(|j| {
            j.project_id != caller_pid && !j.target_project_ids.iter().any(|t| t == caller_pid)
        }) {
            return err_outcome(
                AgentErrorCode::CrossProjectAccessDenied,
                &format!(
                    "巡检权限隔离：禁止修改其他作用域（{}）的巡检任务 `{jid}`。",
                    ej.project_id
                ),
            );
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
    let target_project_ids = ctx
        .args
        .has_any(&["targetProjectIds"])
        .then(|| ctx.args.opt_str_vec("targetProjectIds"));
    let active_sweep_every_n_rounds = ctx
        .args
        .u64("activeSweepEveryNRounds")
        .and_then(|n| u32::try_from(n).ok());
    let reclassify_as = ctx.args.trimmed("reclassifyAs").map(String::from);
    let update_params = crate::patrol_jobs::UpdatePatrolJobParams {
        target_project_ids,
        title: ctx.args.str("title").map(String::from),
        description: ctx.args.str("description").map(String::from),
        check_prompt: ctx.args.str("checkPrompt").map(String::from),
        schedule,
        script_command: ctx.args.str("scriptCommand").map(String::from),
        script_timeout_secs: ctx.args.u64("scriptTimeoutSecs"),
        active_sweep_every_n_rounds,
        reclassify_as: reclassify_as.clone(),
        deliver_to_agent_key: ctx.args.str("deliverToAgentKey").map(String::from),
        runner_agent_key,
        enabled: ctx.args.bool("enabled"),
        check_state: ctx.args.parse("checkState"),
        action_items: ctx.args.parse("actionItems"),
        changed: ctx.args.bool("changed"),
        delta_summary: ctx.args.str("deltaSummary").map(String::from),
        playbook_content: ctx.args.str("playbookContent").map(String::from),
    };
    if let Some(ref mode) = reclassify_as {
        if patrol_singleton_denied(caller_policy.can_manage_global_workspace) {
            return err_outcome(
                AgentErrorCode::CrossProjectAccessDenied,
                "仅全局 CEO (`global:ceo`) 可对历史项目级巡检任务执行归口分流（`reclassifyAs`）。",
            );
        }
        let res = ctx
            .rt
            .reclassify_patrol_job(jid, mode, update_params)
            .map_err(|e| e.to_string())?;
        return ok_payload(res);
    }
    let job = ctx
        .rt
        .update_patrol_job(jid, update_params)
        .map_err(|e| e.to_string())?;
    ok_payload(json!({ "ok": true, "job": job }))
}

pub(super) fn op_patrol_delete(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let caller_policy = ha_operators::fsm::lookup_role_policy_for_key(ctx.holder, ctx.snap.policy_subagent_role(), false);
    if patrol_singleton_denied(caller_policy.can_manage_global_workspace) {
        return err_outcome(
            AgentErrorCode::CrossProjectAccessDenied,
            "持久化全局巡检仅允许全局 CEO (`global:ceo`) 或控制台删除。",
        );
    }
    let jid = ctx.args.str_or("jobId", "");
    ctx.rt.delete_patrol_job(jid).map_err(|e| e.to_string())?;
    ok_payload(json!({ "ok": true, "deletedJobId": jid }))
}

pub(super) fn op_patrol_trigger(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.str_or("jobId", "");
    ctx.rt
        .trigger_patrol_job(jid, true)
        .map(|v| ok_text(v.to_string()))
        .map_err(|e| e.to_string())?
}
