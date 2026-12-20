use super::*;

pub(crate) fn read_tail_lines(path: &str, tail_lines: usize) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(tail_lines);
    Some(lines[start..].join("\n"))
}

pub(crate) fn op_exec_status(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let job_id_opt = ctx.args.trimmed("jobId");
    let tail_lines = ctx.args.u64_or("tailLines", 40).clamp(1, 200) as usize;
    let jobs = ctx.rt.list_managed_exec_jobs(Some(ctx.task_id));

    let targeted: Vec<&ManagedExecJobRecord> = match job_id_opt {
        Some(jid) => {
            let Some(job) = jobs.iter().find(|j| j.job_id == jid) else {
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::InvalidInput,
                    &format!("当前任务 {} 下未找到托管作业 `{jid}`", ctx.task_id),
                ));
            };
            vec![job]
        }
        None => jobs.iter().collect(),
    };

    let has_running_target = targeted
        .iter()
        .any(|j| j.status == ManagedExecStatus::Running);
    let sig = format!(
        "turn={}:target={}:jobs={}",
        ctx.snap.turn_count,
        job_id_opt.unwrap_or("*"),
        targeted
            .iter()
            .map(|j| format!("{}:{:?}", j.job_id, j.status))
            .collect::<Vec<_>>()
            .join(",")
    );
    let repeated_same_turn = {
        let st = ctx.rt.read_state();
        st.managed_exec_last_poll_sig
            .get(ctx.task_id)
            .is_some_and(|prev| prev == &sig)
    };
    let poll_action = evaluate_exec_status_poll(ExecStatusPollFacts {
        has_running_target,
        repeated_same_turn_running_sig: repeated_same_turn,
    })
    .map_err(|e| ha_operators::fsm::format_agent_error(AgentErrorCode::OperationFailed, &e))?;

    if poll_action == ExecStatusPollAction::RejectIdleSpinPoll {
        return Err(ha_operators::fsm::format_agent_error(
            AgentErrorCode::OperationFailed,
            "后台托管命令仍在运行中且状态未发生变化，内核已挂载终结中断自动唤醒；禁止在同一轮重复调用 exec.status 空转轮询，请立即调用 turn.end(outcome=\"succeeded\") 休眠等待结果投递唤醒。",
        ));
    }
    ctx.rt
        .write_state()
        .managed_exec_last_poll_sig
        .insert(ctx.task_id.to_string(), sig);

    if let Some(jid) = job_id_opt {
        let job = jobs.into_iter().find(|j| j.job_id == jid).unwrap();
        let tail = read_tail_lines(&job.log_path, tail_lines);
        return ok_json(json!({
            "ok": true,
            "job": job,
            "statusZh": managed_exec_status_zh(job.status),
            "logTail": tail,
        }));
    }
    let now = chrono::Utc::now();
    let items: Vec<Value> = jobs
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
            let tail = read_tail_lines(&job.log_path, tail_lines);
            json!({
                "jobId": job.job_id,
                "kind": job.kind,
                "device": job.device,
                "command": job.command,
                "status": job.status,
                "statusZh": managed_exec_status_zh(job.status),
                "wakePolicy": job.wake_policy,
                "elapsedSecs": elapsed_secs,
                "exitCode": job.exit_code,
                "delivered": job.delivered,
                "logPath": job.log_path,
                "error": job.error,
                "logTail": tail,
            })
        })
        .collect();
    ok_json(json!({
        "ok": true,
        "taskId": ctx.task_id,
        "jobs": items,
        "coalesceWindowSecs": DEFAULT_MANAGED_EXEC_COALESCE_WINDOW_MS / 1000,
    }))
}

pub(crate) fn op_exec_cancel(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let jid = ctx.args.trimmed("jobId").ok_or_else(|| {
        ha_operators::fsm::format_agent_error(
            AgentErrorCode::InvalidInput,
            "exec.cancel requires `jobId`",
        )
    })?;
    let reason = ctx.args.str_or("reason", "caller cancelled via exec.cancel");
    let abort_tx = {
        let mut st = ctx.rt.write_state();
        st.managed_exec_last_poll_sig.remove(ctx.task_id);
        let Some(job) = st.managed_exec_jobs.get(jid) else {
            return Err(ha_operators::fsm::format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("未找到托管作业 `{jid}`"),
            ));
        };
        if job.task_id != ctx.task_id {
            return Err(ha_operators::fsm::format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!("托管作业 `{jid}` 不属于当前任务 {}", ctx.task_id),
            ));
        }
        if job.status.is_terminal() {
            return ok_json(json!({
                "ok": true,
                "jobId": jid,
                "status": job.status,
                "alreadyTerminal": true,
            }));
        }
        st.managed_exec_abort_txs.get(jid).cloned()
    };
    if let Some(tx) = abort_tx {
        if let Err(_err) = tx.send(true) {
            // receiver already dropped
        }
    } else {
        ctx.rt.complete_managed_exec_job(
            jid,
            ManagedExecStatus::Cancelled,
            None,
            0,
            None,
            Some(reason.to_string()),
            0,
        );
    }
    ok_json(json!({
        "ok": true,
        "jobId": jid,
        "cancelling": true,
        "reason": reason,
    }))
}
