use super::*;
use super::capture::*;
use super::exec_types::*;

impl KernelRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_local_shell_unified(
        self: &Arc<Self>,
        task_id: &str,
        holder: &str,
        call: &ToolCall,
        action: AdmittedToolAction,
        semantic_meta: AdmittedToolSemanticMeta,
        ws_root: &std::path::Path,
        sandbox: &SandboxConfig,
        is_runtime_data_root: bool,
        turn_abort_rx: &mut watch::Receiver<bool>,
    ) -> ToolResult {
        let explicit_managed = call
            .arguments
            .get("managed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let wake_policy_raw = call
            .arguments
            .get("wakePolicy")
            .or_else(|| call.arguments.get("wake_policy"))
            .and_then(Value::as_str);
        let wake_policy = match ha_operators::fsm::parse_managed_exec_wake_policy(wake_policy_raw) {
            Ok(p) => p,
            Err(err) => return failed_local_tool_result(call, semantic_meta, err, Vec::new()),
        };
        let explicit_ms = call.arguments.get("timeoutMs").and_then(Value::as_u64);
        let explicit_secs = call
            .arguments
            .get("timeoutSecs")
            .or_else(|| call.arguments.get("timeoutSec"))
            .and_then(Value::as_u64);
        let grace_ms = self.exec_sync_grace_ms();
        let default_timeout_ms = if explicit_managed {
            ha_operators::fsm::DEFAULT_MANAGED_EXEC_TIMEOUT_SECS.saturating_mul(1_000)
        } else {
            ha_operators::fsm::DEFAULT_MANAGED_EXEC_TIMEOUT_SECS
                .saturating_mul(1_000)
                .max(DEFAULT_SHELL_TIMEOUT_MS)
        };
        let total_timeout_ms = ha_operators::fsm::resolve_exec_total_timeout_ms(
            explicit_ms,
            explicit_secs,
            default_timeout_ms,
        );
        let timeout_secs_for_record = ha_operators::fsm::resolve_managed_exec_timeout_secs(
            Some(total_timeout_ms),
            explicit_secs,
        );
        let wait_mode = match evaluate_exec_wait_mode(ExecWaitModeFacts {
            explicit_managed,
            zero_sync_grace: grace_ms == 0,
            total_timeout_within_grace: total_timeout_ms <= grace_ms,
        }) {
            Ok(m) => m,
            Err(err) => return failed_local_tool_result(call, semantic_meta, err, Vec::new()),
        };

        let raw_cmd = call
            .arguments
            .get("command")
            .or_else(|| call.arguments.get("cmd"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let purpose = call
            .arguments
            .get("purpose")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        match action {
            AdmittedToolAction::ExecReadonlyPlan { plan, .. } => {
                if wait_mode == ExecWaitMode::ImmediateAsyncDetach {
                    let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                    let (job_abort_tx, mut job_abort_rx) = watch::channel(false);
                    let rec = self.build_and_register_managed_job(
                        &job_id,
                        &log_path,
                        ManagedJobSeed::local(task_id, holder, raw_cmd, ws_root, purpose, timeout_secs_for_record, wake_policy),
                        None,
                        job_abort_tx,
                    );
                    let rt = Arc::clone(self);
                    tokio::spawn(async move {
                        let t0 = std::time::Instant::now();
                        let sink = match LiveOutputCapture::create_with_log_file(&log_path, Vec::new()).await {
                            Ok(s) => s,
                            Err(err) => {
                                rt.complete_managed_exec_job(
                                    &job_id,
                                    ManagedExecStatus::Failed,
                                    None,
                                    t0.elapsed().as_millis() as u64,
                                    None,
                                    Some(err),
                                    0,
                                );
                                return;
                            }
                        };
                        let res = ha_operators::tool_ops::run_readonly_plan(
                            &plan,
                            &plan.repo_root,
                            Some(total_timeout_ms),
                            Some(&mut job_abort_rx),
                        )
                        .await;
                        let duration_ms = t0.elapsed().as_millis() as u64;
                        match res {
                            Ok(out) => {
                                sink.append_note(&out).await;
                                let preview = sink.finish_preview().await;
                                rt.complete_managed_exec_job(
                                    &job_id,
                                    ManagedExecStatus::Succeeded,
                                    Some(0),
                                    duration_ms,
                                    preview,
                                    None,
                                    0,
                                );
                            }
                            Err(err) => {
                                sink.append_note(&err).await;
                                let preview = sink.finish_preview().await;
                                let next_status = if *job_abort_rx.borrow() {
                                    ManagedExecStatus::Cancelled
                                } else if err.contains("timed out") {
                                    ManagedExecStatus::TimedOut
                                } else {
                                    ManagedExecStatus::Failed
                                };
                                rt.complete_managed_exec_job(
                                    &job_id,
                                    next_status,
                                    None,
                                    duration_ms,
                                    preview,
                                    Some(err),
                                    0,
                                );
                            }
                        }
                    });
                    let payload = Self::build_managed_detach_payload(
                        &rec,
                        self.managed_exec_coalesce_window_ms(),
                        !explicit_managed,
                        0,
                        None,
                        None,
                    );
                    return semantic_meta.into_succeeded_result(
                        call,
                        serde_json::to_string_pretty(&payload)
                            .unwrap_or_else(|_| payload.to_string()),
                        Vec::new(),
                    );
                }

                let (job_abort_tx, mut job_abort_rx) = watch::channel(false);
                let t0 = std::time::Instant::now();
                let mut plan_task = tokio::spawn(async move {
                    let res = ha_operators::tool_ops::run_readonly_plan(
                        &plan,
                        &plan.repo_root,
                        Some(total_timeout_ms),
                        Some(&mut job_abort_rx),
                    )
                    .await;
                    (res, *job_abort_rx.borrow())
                });
                if wait_mode == ExecWaitMode::BoundedSyncOnly {
                    tokio::select! {
                        biased;
                        _ = wait_for_abort_watch(turn_abort_rx) => {
                            if let Err(_err) = job_abort_tx.send(true) {
                                // receiver already dropped
                            }
                            if let Err(err) = plan_task.await {
                                eprintln!("[ha-runtime][managed_exec] aborted readonly plan join failed: {err}");
                            }
                            return failed_local_tool_result(
                                call,
                                semantic_meta,
                                "[tool skipped: task aborted or steered during execution]".into(),
                                Vec::new(),
                            );
                        }
                        joined = &mut plan_task => {
                            return match joined {
                                Ok((Ok(out), _)) => semantic_meta.into_succeeded_result(call, out, Vec::new()),
                                Ok((Err(err), _)) => failed_local_tool_result(call, semantic_meta, err, Vec::new()),
                                Err(e) => failed_local_tool_result(call, semantic_meta, format!("readonly plan join error: {e}"), Vec::new()),
                            };
                        }
                    }
                }
                let phase1 = tokio::select! {
                    biased;
                    _ = wait_for_abort_watch(turn_abort_rx) => Err(true),
                    joined = &mut plan_task => Ok(joined),
                    _ = tokio::time::sleep(Duration::from_millis(grace_ms)) => Err(false),
                };
                match phase1 {
                    Ok(Ok((Ok(out), _))) => {
                        semantic_meta.into_succeeded_result(call, out, Vec::new())
                    }
                    Ok(Ok((Err(err), _))) => {
                        failed_local_tool_result(call, semantic_meta, err, Vec::new())
                    }
                    Ok(Err(e)) => failed_local_tool_result(
                        call,
                        semantic_meta,
                        format!("readonly plan join error: {e}"),
                        Vec::new(),
                    ),
                    Err(true) => {
                        if let Err(_err) = job_abort_tx.send(true) {
                            // receiver already dropped
                        }
                        if let Err(err) = plan_task.await {
                            eprintln!("[ha-runtime][managed_exec] aborted phase1 plan join failed: {err}");
                        }
                        failed_local_tool_result(
                            call,
                            semantic_meta,
                            "[tool skipped: task aborted or steered during execution]".into(),
                            Vec::new(),
                        )
                    }
                    Err(false) => {
                        let elapsed_ms = t0.elapsed().as_millis() as u64;
                        let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                        let rec = self.build_and_register_managed_job(
                            &job_id,
                            &log_path,
                            ManagedJobSeed::local(task_id, holder, raw_cmd, ws_root, purpose, timeout_secs_for_record, wake_policy),
                            None,
                            job_abort_tx,
                        );
                        let rt = Arc::clone(self);
                        tokio::spawn(async move {
                            let sink =
                                LiveOutputCapture::create_with_log_file(&log_path, Vec::new())
                                    .await
                                    .ok();
                            match plan_task.await {
                                Ok((Ok(out), _)) => {
                                    let preview = if let Some(ref s) = sink {
                                        s.append_note(&out).await;
                                        s.finish_preview().await
                                    } else {
                                        Some(out.chars().take(1800).collect())
                                    };
                                    rt.complete_managed_exec_job(
                                        &job_id,
                                        ManagedExecStatus::Succeeded,
                                        Some(0),
                                        t0.elapsed().as_millis() as u64,
                                        preview,
                                        None,
                                        0,
                                    );
                                }
                                Ok((Err(err), aborted)) => {
                                    let preview = if let Some(ref s) = sink {
                                        s.append_note(&err).await;
                                        s.finish_preview().await
                                    } else {
                                        None
                                    };
                                    let next_status = if aborted {
                                        ManagedExecStatus::Cancelled
                                    } else if err.contains("timed out") {
                                        ManagedExecStatus::TimedOut
                                    } else {
                                        ManagedExecStatus::Failed
                                    };
                                    rt.complete_managed_exec_job(
                                        &job_id,
                                        next_status,
                                        None,
                                        t0.elapsed().as_millis() as u64,
                                        preview,
                                        Some(err),
                                        0,
                                    );
                                }
                                Err(e) => {
                                    rt.complete_managed_exec_job(
                                        &job_id,
                                        ManagedExecStatus::Failed,
                                        None,
                                        t0.elapsed().as_millis() as u64,
                                        None,
                                        Some(format!("readonly plan join error: {e}")),
                                        0,
                                    );
                                }
                            }
                        });
                        let payload = Self::build_managed_detach_payload(
                            &rec,
                            self.managed_exec_coalesce_window_ms(),
                            true,
                            elapsed_ms,
                            None,
                            None,
                        );
                        semantic_meta.into_succeeded_result(
                            call,
                            serde_json::to_string_pretty(&payload)
                                .unwrap_or_else(|_| payload.to_string()),
                            Vec::new(),
                        )
                    }
                }
            }
            AdmittedToolAction::ExecBashShell {
                command,
                seatbelt_profile,
                ..
            } => {
                let concurrent_local = self.read_state().managed_exec_jobs.values().any(|j| {
                    j.task_id == task_id
                        && j.kind == ManagedExecKind::LocalShell
                        && j.status == ManagedExecStatus::Running
                });
                let snap_mode = shell_snapshot::evaluate_shell_snapshot_mode(is_runtime_data_root);
                let before_snap =
                    if !concurrent_local && snap_mode == ShellSnapshotMode::SnapshotBeforeAfter {
                        match shell_snapshot::snapshot_workspace_async(
                            ws_root.to_path_buf(),
                            sandbox.clone(),
                            Some(turn_abort_rx),
                        )
                        .await
                        {
                            Ok(s) => Some(s),
                            Err(err)
                                if *turn_abort_rx.borrow()
                                    || err == shell_snapshot::SNAPSHOT_CANCELLED_ERR =>
                            {
                                return failed_local_tool_result(
                                    call,
                                    semantic_meta,
                                    "[tool skipped: task aborted or steered during execution]"
                                        .into(),
                                    Vec::new(),
                                );
                            }
                            Err(err) => {
                                return failed_local_tool_result(
                                    call,
                                    semantic_meta,
                                    err,
                                    Vec::new(),
                                );
                            }
                        }
                    } else {
                        None
                    };

                let mut cmd_builder = if let Some(profile) = seatbelt_profile {
                    let mut sb_cmd = Command::new("/usr/bin/sandbox-exec");
                    sb_cmd
                        .arg("-p")
                        .arg(profile)
                        .arg("/bin/bash")
                        .arg("-lc")
                        .arg(&command);
                    sb_cmd
                } else {
                    let mut bash_cmd = Command::new("/bin/bash");
                    bash_cmd.arg("-lc").arg(&command);
                    bash_cmd
                };
                cmd_builder
                    .current_dir(ws_root)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .kill_on_drop(true);
                #[cfg(unix)]
                {
                    cmd_builder.process_group(0);
                }

                let t0 = std::time::Instant::now();
                let mut child = match cmd_builder.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        return failed_local_tool_result(
                            call,
                            semantic_meta,
                            format!("shell spawn failed: {e}"),
                            Vec::new(),
                        );
                    }
                };
                let child_pid = child.id();
                let sink = LiveOutputCapture::new_in_memory(Vec::new());
                let mut out_pump = tokio::spawn(pump_pipe_to_capture(
                    child.stdout.take(),
                    Arc::clone(&sink),
                    false,
                ));
                let mut err_pump = tokio::spawn(pump_pipe_to_capture(
                    child.stderr.take(),
                    Arc::clone(&sink),
                    true,
                ));

                let phase1 = await_child_phase1(
                    &mut child,
                    wait_mode,
                    total_timeout_ms,
                    grace_ms,
                    Some(turn_abort_rx),
                    "shell wait failed",
                )
                .await;

                match phase1 {
                    Phase1WaitOutcome::Exited(status) => {
                        drain_pipe_pump(&mut out_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                        drain_pipe_pump(&mut err_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                        let (stdout_str, stderr_str) = sink.take_sync_streams().await;
                        let combined = format!("{stdout_str}{stderr_str}").trim().to_string();
                        let process_error = (!status.success()).then(|| {
                            format!(
                                "Command failed (exit code {}):\n{combined}",
                                status.code().unwrap_or(-1)
                            )
                        });
                        let file_changes = match before_snap.as_ref() {
                            Some(before) => {
                                match shell_snapshot::snapshot_workspace_async(
                                    ws_root.to_path_buf(),
                                    sandbox.clone(),
                                    Some(turn_abort_rx),
                                )
                                .await
                                .and_then(|after| shell_snapshot::diff_snapshots(before, &after))
                                {
                                    Ok(changes) => changes,
                                    Err(e)
                                        if *turn_abort_rx.borrow()
                                            || e == shell_snapshot::SNAPSHOT_CANCELLED_ERR =>
                                    {
                                        return failed_local_tool_result(
                                            call,
                                            semantic_meta,
                                            "[tool skipped: task aborted or steered during execution]"
                                                .into(),
                                            Vec::new(),
                                        );
                                    }
                                    Err(e) => {
                                        let msg = match process_error {
                                            Some(reason) => {
                                                format!("{reason}\nFile evidence collection failed: {e}")
                                            }
                                            None => format!("File evidence collection failed: {e}"),
                                        };
                                        return failed_local_tool_result(
                                            call,
                                            semantic_meta,
                                            msg,
                                            Vec::new(),
                                        );
                                    }
                                }
                            }
                            None => Vec::new(),
                        };
                        match process_error {
                            Some(reason) => {
                                failed_local_tool_result(call, semantic_meta, reason, file_changes)
                            }
                            None => {
                                let output = if combined.is_empty() {
                                    "(no output)".to_string()
                                } else {
                                    combined
                                };
                                semantic_meta.into_succeeded_result(call, output, file_changes)
                            }
                        }
                    }
                    Phase1WaitOutcome::TurnAborted => {
                        out_pump.abort();
                        err_pump.abort();
                        if let Err(err) = stop_process_group(&mut child, child_pid).await {
                            eprintln!("[ha-runtime][managed_exec] stop_process_group on turn abort failed: {err}");
                        }
                        failed_local_tool_result(
                            call,
                            semantic_meta,
                            "[tool skipped: task aborted or steered during execution]".into(),
                            Vec::new(),
                        )
                    }
                    Phase1WaitOutcome::TimedOut | Phase1WaitOutcome::WaitError(_) => {
                        let reason = match phase1 {
                            Phase1WaitOutcome::TimedOut => format!(
                                "shell timed out after {total_timeout_ms}ms (pass timeoutMs or timeoutSecs if a longer command is genuinely needed)"
                            ),
                            Phase1WaitOutcome::WaitError(e) => e,
                            _ => unreachable!(),
                        };
                        out_pump.abort();
                        err_pump.abort();
                        let stopped = stop_process_group(&mut child, child_pid).await;
                        let detail = match stopped {
                            Ok(()) => "process group confirmed gone; descendant termination not provable".to_string(),
                            Err(e) => format!("process termination not confirmed: {e}"),
                        };
                        failed_local_tool_result(
                            call,
                            semantic_meta,
                            format!("{reason}\nFile changes unregistered (uncertain stop): {detail}"),
                            Vec::new(),
                        )
                    }
                    Phase1WaitOutcome::GraceElapsed => {
                        let elapsed_ms = t0.elapsed().as_millis() as u64;
                        let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                        if let Err(err) = sink.attach_log_file(&log_path).await {
                            out_pump.abort();
                            err_pump.abort();
                            if let Err(stop_err) = stop_process_group(&mut child, child_pid).await {
                                eprintln!("[ha-runtime][managed_exec] stop_process_group after attach_log_file error failed: {stop_err}");
                            }
                            return failed_local_tool_result(call, semantic_meta, err, Vec::new());
                        }
                        let initial_preview = sink.current_preview().await;
                        let (job_abort_tx, mut job_abort_rx) = watch::channel(false);
                        let rec = self.build_and_register_managed_job(
                            &job_id,
                            &log_path,
                            ManagedJobSeed::local(task_id, holder, raw_cmd, ws_root, purpose, timeout_secs_for_record, wake_policy),
                            initial_preview.clone(),
                            job_abort_tx,
                        );

                        let remaining_ms = total_timeout_ms.saturating_sub(elapsed_ms).max(1);
                        let rt = Arc::clone(self);
                        let ws_owned = ws_root.to_path_buf();
                        let sb_owned = sandbox.clone();
                        let task_id_owned = task_id.to_string();
                        let call_id_owned = call.call_id.clone();
                        let job_id_owned = job_id.clone();

                        tokio::spawn(async move {
                            let wait_res = tokio::select! {
                                biased;
                                _ = wait_for_abort_watch(&mut job_abort_rx) => Err((
                                    ManagedExecStatus::Cancelled,
                                    "托管命令已被取消或随任务停止终止".to_string(),
                                )),
                                _ = tokio::time::sleep(Duration::from_millis(remaining_ms)) => Err((
                                    ManagedExecStatus::TimedOut,
                                    format!("托管命令执行超时（已超过 {timeout_secs_for_record}s，可通过 timeoutSecs 参数调整上限，最大 3600s）"),
                                )),
                                status = child.wait() => match status {
                                    Ok(st) => Ok(st),
                                    Err(e) => Err((ManagedExecStatus::Failed, format!("shell wait failed: {e}"))),
                                },
                            };
                            match wait_res {
                                Ok(status) => {
                                    drain_pipe_pump(&mut out_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                                    drain_pipe_pump(&mut err_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                                    if concurrent_local {
                                        sink.append_note("\n[note] 同任务存在并发本地命令，跳过自动文件变更归因；请用 git status 核对工作区。\n").await;
                                    }
                                    let duration_ms = t0.elapsed().as_millis() as u64;
                                    let preview = sink.finish_preview().await;
                                    let exit_code = status.code();
                                    let file_changes_recorded = if let Some(ref before) = before_snap
                                    {
                                        match shell_snapshot::snapshot_workspace_async(
                                            ws_owned.clone(),
                                            sb_owned.clone(),
                                            Some(&mut job_abort_rx),
                                        )
                                        .await
                                        .and_then(|after| {
                                            shell_snapshot::diff_snapshots(before, &after)
                                        }) {
                                            Ok(changes)
                                                if file_changes_prove_delivery(
                                                    &changes,
                                                    DeliveryPolicyVersion::Current,
                                                ) =>
                                            {
                                                let source = format!(
                                                    "self:managed_exec:{call_id_owned}:{job_id_owned}"
                                                );
                                                let update = BTreeMap::from([(
                                                    "accountedDeliverySources".into(),
                                                    Value::Array(vec![Value::String(source)]),
                                                )]);
                                                let jpath = rt.store.journal_path(&task_id_owned);
                                                if rt
                                                    .store
                                                    .append(&jpath, "task.updated", update)
                                                    .is_ok()
                                                {
                                                    if let Some(cur) = rt
                                                        .store
                                                        .rebuild_task_snapshot(&task_id_owned)
                                                    {
                                                        rt.cache_task_snapshot(
                                                            &task_id_owned,
                                                            cur,
                                                        );
                                                    }
                                                }
                                                changes.len()
                                            }
                                            _ => 0,
                                        }
                                    } else {
                                        0
                                    };
                                    let (next_status, err) = if status.success() {
                                        (ManagedExecStatus::Succeeded, None)
                                    } else {
                                        (
                                            ManagedExecStatus::Failed,
                                            Some(format!(
                                                "Command failed (exit code {})",
                                                exit_code.unwrap_or(-1)
                                            )),
                                        )
                                    };
                                    rt.complete_managed_exec_job(
                                        &job_id_owned,
                                        next_status,
                                        exit_code,
                                        duration_ms,
                                        preview,
                                        err,
                                        file_changes_recorded,
                                    );
                                }
                                Err((next_status, reason)) => {
                                    out_pump.abort();
                                    err_pump.abort();
                                    if let Err(err) = stop_process_group(&mut child, child_pid).await {
                                        if !err.contains("No such process") {
                                            eprintln!("[ha-runtime][managed_exec] detached local stop_process_group failed: {err}");
                                        }
                                    }
                                    sink.append_note(&format!("\n[terminated] {reason}\n"))
                                        .await;
                                    let preview = sink.finish_preview().await;
                                    rt.complete_managed_exec_job(
                                        &job_id_owned,
                                        next_status,
                                        None,
                                        t0.elapsed().as_millis() as u64,
                                        preview,
                                        Some(reason),
                                        0,
                                    );
                                }
                            }
                        });

                        let payload = Self::build_managed_detach_payload(
                            &rec,
                            self.managed_exec_coalesce_window_ms(),
                            !explicit_managed,
                            elapsed_ms,
                            initial_preview,
                            None,
                        );
                        semantic_meta.into_succeeded_result(
                            call,
                            serde_json::to_string_pretty(&payload)
                                .unwrap_or_else(|_| payload.to_string()),
                            Vec::new(),
                        )
                    }
                }
            }
            _ => failed_local_tool_result(
                call,
                semantic_meta,
                "unsupported action for execute_local_shell_unified".into(),
                Vec::new(),
            ),
        }
    }
}
