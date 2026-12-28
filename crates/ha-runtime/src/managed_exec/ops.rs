use super::*;

pub(crate) fn read_tail_lines(path: &str, tail_lines: usize) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(tail_lines);
    Some(lines[start..].join("\n"))
}

fn job_remaining_secs(job: &ManagedExecJobRecord, now: chrono::DateTime<chrono::Utc>) -> u64 {
    if job.status != ManagedExecStatus::Running {
        return 0;
    }
    let elapsed = chrono::DateTime::parse_from_rfc3339(&job.started_at)
        .ok()
        .map(|dt| {
            now.signed_duration_since(dt.with_timezone(&chrono::Utc))
                .num_seconds()
                .max(0) as u64
        })
        .unwrap_or(0);
    job.timeout_secs.saturating_sub(elapsed)
}

fn job_access_facts_in_state(
    tasks: &std::collections::HashMap<String, std::sync::Arc<ha_types::TaskSnapshot>>,
    ctx: &KernelToolCtx<'_>,
    job: &ManagedExecJobRecord,
    is_read_op: bool,
) -> ExecJobAccessFacts {
    let is_owner_task = job.task_id == ctx.task_id;
    let caller_proj = ctx.snap.project_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let job_proj = tasks
        .get(&job.task_id)
        .and_then(|t| t.project_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let derived = ha_types::project_id_from_agent_key(&job.holder_agent);
            (!derived.is_empty()).then_some(derived)
        });
    let same_project = matches!((caller_proj, job_proj), (Some(a), Some(b)) if a == b);
    let role = ha_types::ConsoleAgentRole::from_agent_key(ctx.holder);
    let caller_is_orchestrator_or_explicit = matches!(
        role,
        ha_types::ConsoleAgentRole::Ceo
            | ha_types::ConsoleAgentRole::Explicit
            | ha_types::ConsoleAgentRole::Implicit
            | ha_types::ConsoleAgentRole::Patrol
    ) && ctx.snap.subagent_role.is_none();
    ExecJobAccessFacts {
        is_owner_task,
        same_project,
        is_read_op,
        caller_is_orchestrator_or_explicit,
    }
}

pub(crate) fn op_exec_status(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let job_id_opt = ctx.args.trimmed("jobId");
    let scope = ctx.args.trimmed_or("scope", "task");
    let tail_lines = ctx.args.u64_or("tailLines", 40).clamp(1, 200) as usize;
    let visible_jobs: Vec<ManagedExecJobRecord> = {
        let sched = ctx.rt.read_scheduler();
        let st = ctx.rt.read_exec_pool();
        let mut jobs: Vec<ManagedExecJobRecord> = if let Some(jid) = job_id_opt {
            let Some(job) = st.managed_exec_jobs.get(jid) else {
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!("未找到托管作业 `{jid}`"),
                ));
            };
            let facts = job_access_facts_in_state(&sched.tasks, ctx, job, true);
            match evaluate_exec_job_access(facts) {
                Ok(ExecJobAccessAction::Allow) => vec![job.clone()],
                Ok(ExecJobAccessAction::Deny) => {
                    return Err(ha_operators::fsm::format_agent_error(
                        AgentErrorCode::InvalidInput,
                        &format!("无权查看托管作业 `{jid}`（仅同项目任务可读）"),
                    ));
                }
                Err(err) => {
                    return Err(ha_operators::fsm::format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &err,
                    ));
                }
            }
        } else if scope.eq_ignore_ascii_case("project") {
            st.managed_exec_jobs
                .values()
                .filter(|j| {
                    matches!(
                        evaluate_exec_job_access(job_access_facts_in_state(&sched.tasks, ctx, j, true)),
                        Ok(ExecJobAccessAction::Allow)
                    )
                })
                .cloned()
                .collect()
        } else {
            st.managed_exec_jobs
                .values()
                .filter(|j| j.task_id == ctx.task_id)
                .cloned()
                .collect()
        };
        jobs.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        jobs
    };

    let has_running_target = visible_jobs
        .iter()
        .any(|j| j.status == ManagedExecStatus::Running);
    let repeated_same_turn_running_sig = if has_running_target {
        let tail = ctx.rt.read_task_journal_tail(ctx.task_id, 64);
        ha_operators::fsm::has_prior_same_turn_exec_status_poll(
            &tail,
            &ctx.call.call_id,
            job_id_opt,
            scope,
        )
    } else {
        false
    };
    let poll_action = evaluate_exec_status_poll(ExecStatusPollFacts {
        has_running_target,
        repeated_same_turn_running_sig,
    })
    .map_err(|e| ha_operators::fsm::format_agent_error(AgentErrorCode::OperationFailed, &e))?;
    let yield_reminder = match poll_action {
        ha_operators::fsm::ExecStatusPollAction::AllowSnapshot => None,
        ha_operators::fsm::ExecStatusPollAction::AllowSnapshotWithYieldReminder => Some(
            "该托管作业仍在运行中，且本轮已重复查询过 exec.status。请勿继续轮询，若无其他独立工作请立即调用 turn.end(outcome=\"succeeded\", deliveryOutcome=\"handed_off\") 休眠让出槽位，命令完成或超时时内核会自动唤醒并投递结果。"
        ),
    };

    let now = chrono::Utc::now();
    if job_id_opt.is_some() {
        let job = visible_jobs.into_iter().next().expect("checked non-empty");
        let remaining_secs = job_remaining_secs(&job, now);
        let tail = read_tail_lines(&job.log_path, tail_lines);
        let mut payload = json!({
            "ok": true,
            "job": job,
            "statusZh": managed_exec_status_zh(job.status),
            "timeoutSecs": job.timeout_secs,
            "remainingSecs": remaining_secs,
            "defaultTimeoutSecs": DEFAULT_MANAGED_EXEC_TIMEOUT_SECS,
            "minTimeoutSecs": MIN_MANAGED_EXEC_TIMEOUT_SECS,
            "maxTimeoutSecs": MAX_MANAGED_EXEC_TIMEOUT_SECS,
            "canModifyTimeout": job.status == ManagedExecStatus::Running,
            "pollingDetected": yield_reminder.is_some(),
            "logTail": tail,
        });
        if let Some(msg) = yield_reminder {
            payload["yieldReminder"] = json!(msg);
        }
        return ok_json(payload);
    }
    let items: Vec<Value> = visible_jobs
        .into_iter()
        .map(|job| {
            let elapsed_secs = if job.status == ManagedExecStatus::Running {
                chrono::DateTime::parse_from_rfc3339(&job.started_at)
                    .ok()
                    .map(|dt| {
                        now.signed_duration_since(dt.with_timezone(&chrono::Utc))
                            .num_seconds()
                            .max(0)
                    })
            } else {
                job.duration_ms.map(|ms| (ms / 1000) as i64)
            };
            let remaining_secs = job_remaining_secs(&job, now);
            let tail = read_tail_lines(&job.log_path, tail_lines);
            json!({
                "jobId": job.job_id,
                "taskId": job.task_id,
                "kind": job.kind,
                "device": job.device,
                "command": job.command,
                "status": job.status,
                "statusZh": managed_exec_status_zh(job.status),
                "wakePolicy": job.wake_policy,
                "elapsedSecs": elapsed_secs,
                "timeoutSecs": job.timeout_secs,
                "remainingSecs": remaining_secs,
                "exitCode": job.exit_code,
                "delivered": job.delivered,
                "logPath": job.log_path,
                "error": job.error,
                "logTail": tail,
            })
        })
        .collect();
    let mut payload = json!({
        "ok": true,
        "taskId": ctx.task_id,
        "scope": scope,
        "jobs": items,
        "defaultTimeoutSecs": DEFAULT_MANAGED_EXEC_TIMEOUT_SECS,
        "minTimeoutSecs": MIN_MANAGED_EXEC_TIMEOUT_SECS,
        "maxTimeoutSecs": MAX_MANAGED_EXEC_TIMEOUT_SECS,
        "coalesceWindowSecs": DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS / 1000,
        "pollingDetected": yield_reminder.is_some(),
    });
    if let Some(msg) = yield_reminder {
        payload["yieldReminder"] = json!(msg);
    }
    ok_json(payload)
}

pub(crate) fn op_exec_cancel(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.trimmed("jobId").ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            AgentErrorCode::InvalidInput,
            "exec.cancel requires `jobId`",
        )
    })?;
    let reason = ctx.args.str_or("reason", "caller cancelled via exec.cancel");
    let (task_id, abort_tx) = {
        let sched = ctx.rt.read_scheduler();
        let mut st = ctx.rt.write_exec_pool();
        let Some(job) = st.managed_exec_jobs.get(jid) else {
            return Err(ha_operators::fsm::format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("未找到托管作业 `{jid}`"),
            ));
        };
        let facts = job_access_facts_in_state(&sched.tasks, ctx, job, false);
        match evaluate_exec_job_access(facts) {
            Ok(ExecJobAccessAction::Allow) => {}
            Ok(ExecJobAccessAction::Deny) => {
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!("无权取消托管作业 `{jid}`（仅所属任务或同项目编排者可操作）"),
                ));
            }
            Err(err) => {
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &err,
                ));
            }
        }
        if job.status.is_terminal() {
            let status = job.status;
            return ok_json(json!({
                "ok": true,
                "jobId": jid,
                "status": status,
                "alreadyTerminal": true,
            }));
        }
        let task_id = job.task_id.clone();
        let abort_tx = st.managed_exec_abort_txs.remove(jid);
        st.managed_exec_timeout_txs.remove(jid);
        if let Some(job_mut) = st.managed_exec_jobs.get_mut(jid) {
            if ha_operators::fsm::apply_managed_exec_transition(
                &mut job_mut.status,
                ManagedExecStatus::Cancelled,
            )
            .is_ok()
            {
                job_mut.finished_at = Some(chrono::Utc::now().to_rfc3339());
                job_mut.error = Some(reason.to_string());
                job_mut.delivered = ha_operators::fsm::evaluate_managed_exec_status_policy(
                    ManagedExecStatus::Cancelled,
                )
                .map(|p| p.initial_delivered_on_enter)
                .unwrap_or(true);
            }
        }
        (task_id, abort_tx)
    };
    if let Some(tx) = abort_tx {
        if let Err(_err) = tx.send(true) {
            // receiver already dropped
        }
    }
    ctx.rt.save_managed_exec_jobs();
    ctx.rt.bump_tasks_version();
    ctx.rt.broadcast_update(
        "task.updated",
        json!({
            "taskId": task_id,
            "managedExecCompleted": jid,
            "status": ManagedExecStatus::Cancelled,
        }),
    );
    ok_json(json!({
        "ok": true,
        "jobId": jid,
        "cancelling": true,
        "status": ManagedExecStatus::Cancelled,
        "reason": reason,
    }))
}

pub(crate) fn op_exec_set_timeout(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.trimmed("jobId").ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            AgentErrorCode::InvalidInput,
            "exec.set_timeout requires `jobId`",
        )
    })?;
    let requested_secs = ctx.args.u64("timeoutSecs").ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            AgentErrorCode::InvalidInput,
            "exec.set_timeout requires integer `timeoutSecs` (5..3600)",
        )
    })?;
    let (task_id, previous_timeout_secs, validated_secs, remaining_secs, timeout_tx) = {
        let sched = ctx.rt.read_scheduler();
        let mut st = ctx.rt.write_exec_pool();
        let Some(job_ro) = st.managed_exec_jobs.get(jid) else {
            return Err(ha_operators::fsm::format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("未找到托管作业 `{jid}`"),
            ));
        };
        let facts = job_access_facts_in_state(&sched.tasks, ctx, job_ro, false);
        match evaluate_exec_job_access(facts) {
            Ok(ExecJobAccessAction::Allow) => {}
            Ok(ExecJobAccessAction::Deny) => {
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!("无权修改托管作业 `{jid}` 的超时时间（仅所属任务或同项目编排者可操作）"),
                ));
            }
            Err(err) => {
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &err,
                ));
            }
        }
        let validated_secs =
            validate_managed_exec_timeout_update(job_ro.status, requested_secs).map_err(|msg| {
                ha_operators::fsm::format_agent_error(AgentErrorCode::InvalidInput, &msg)
            })?;
        let tx = st.managed_exec_timeout_txs.get(jid).cloned();
        let job = st
            .managed_exec_jobs
            .get_mut(jid)
            .expect("checked exists above");
        let prev = job.timeout_secs;
        job.timeout_secs = validated_secs;
        let rem = job_remaining_secs(job, chrono::Utc::now());
        (job.task_id.clone(), prev, validated_secs, rem, tx)
    };
    if let Some(tx) = timeout_tx {
        if let Err(err) = tx.send(validated_secs) {
            return Err(ha_operators::fsm::format_agent_error(
                AgentErrorCode::OperationFailed,
                &format!("托管作业 `{jid}` 的监控协程已退出，无法更新超时：{err}"),
            ));
        }
    }
    ctx.rt.save_managed_exec_jobs();
    ctx.rt.bump_tasks_version();
    ctx.rt.broadcast_update(
        "task.updated",
        json!({
            "taskId": task_id,
            "managedExecTimeoutUpdated": jid,
            "timeoutSecs": validated_secs,
        }),
    );
    ok_json(json!({
        "ok": true,
        "jobId": jid,
        "taskId": task_id,
        "previousTimeoutSecs": previous_timeout_secs,
        "timeoutSecs": validated_secs,
        "remainingSecs": remaining_secs,
        "defaultTimeoutSecs": DEFAULT_MANAGED_EXEC_TIMEOUT_SECS,
        "minTimeoutSecs": MIN_MANAGED_EXEC_TIMEOUT_SECS,
        "maxTimeoutSecs": MAX_MANAGED_EXEC_TIMEOUT_SECS,
    }))
}
