use std::sync::Arc;
use super::*;
use super::capture::*;
use super::exec_types::*;
use ha_operators::zterm_bridge_op::{
    build_zterm_exec_args, parse_zterm_exec_json_output, resolve_zterm_cli_bin,
    ZTermExecCliRequest, ZTermShellKind,
};

#[derive(Debug, Clone, Default)]
pub(crate) struct RemoteExecZTermOpts {
    pub(crate) session: Option<String>,
    pub(crate) cwd: Option<String>,
    pub(crate) ttl: Option<String>,
    pub(crate) shell_kind: ZTermShellKind,
}

impl KernelRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_remote_exec_unified(
        self: &Arc<Self>,
        task_id: &str,
        holder: &str,
        call: &ToolCall,
        device: &str,
        raw_cmd: &str,
        effective_cmd: String,
        secrets: Vec<String>,
        used_vault_sudo: bool,
        explicit_managed: bool,
        wake_policy: ManagedExecWakePolicy,
        explicit_timeout_secs: Option<u64>,
        zterm_opts: RemoteExecZTermOpts,
    ) -> Result<String, String> {
        let grace_ms = self.exec_sync_grace_ms();
        let default_secs = ha_operators::fsm::DEFAULT_MANAGED_EXEC_TIMEOUT_SECS;
        let total_timeout_ms = ha_operators::fsm::resolve_exec_total_timeout_ms(
            None,
            explicit_timeout_secs,
            default_secs.saturating_mul(1_000),
        );
        let timeout_secs_for_record = ha_operators::fsm::resolve_managed_exec_timeout_secs(
            Some(total_timeout_ms),
            explicit_timeout_secs,
        );
        let wait_mode = evaluate_exec_wait_mode(ExecWaitModeFacts {
            explicit_managed,
            zero_sync_grace: grace_ms == 0,
            total_timeout_within_grace: total_timeout_ms <= grace_ms,
        })
        .map_err(|e| ha_operators::fsm::format_agent_error(AgentErrorCode::OperationFailed, &e))?;

        let purpose = call
            .arguments
            .get("purpose")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let cli_args = build_zterm_exec_args(&ZTermExecCliRequest {
            device,
            command: &effective_cmd,
            shell_kind: zterm_opts.shell_kind,
            session: zterm_opts.session.as_deref(),
            cwd: zterm_opts.cwd.as_deref(),
            ttl: zterm_opts.ttl.as_deref(),
            timeout_ms: total_timeout_ms,
            json_output: true,
        })
        .map_err(|e| ha_operators::fsm::format_agent_error(AgentErrorCode::InvalidInput, &e))?;

        let mut cmd_builder = Command::new(resolve_zterm_cli_bin());
        cmd_builder
            .args(&cli_args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            cmd_builder.process_group(0);
        }
        drop(effective_cmd);

        let t0 = std::time::Instant::now();
        let mut child = match cmd_builder.spawn() {
            Ok(c) => c,
            Err(e) => {
                let spawn_failure = ha_operators::subjects::s4_execution::plan_managed_spawn_failure(wait_mode);
                if spawn_failure
                    == ha_operators::subjects::s4_execution::ManagedSpawnFailureAction::RegisterFailedBackgroundJob
                {
                    let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                    let (job_abort_tx, _) = watch::channel(false);
                    let rec = self.build_and_register_managed_job(
                        &job_id,
                        &log_path,
                        ManagedJobSeed::remote(task_id, holder, raw_cmd, device, purpose, timeout_secs_for_record, wake_policy),
                        None,
                        job_abort_tx,
                        None,
                    );
                    let err_msg = format!("failed to invoke zterm exec on `{device}`: {e}");
                    let rt = Arc::clone(self);
                    let jid = job_id.clone();
                    tokio::spawn(async move {
                        if let Ok(sink) =
                            LiveOutputCapture::create_with_log_file(&log_path, secrets).await
                        {
                            sink.append_note(&err_msg).await;
                            let prev = sink.finish_preview().await;
                            rt.complete_managed_exec_job(
                                &jid,
                                ManagedExecStatus::Failed,
                                None,
                                0,
                                prev,
                                Some(err_msg),
                                0,
                            );
                        } else {
                            rt.complete_managed_exec_job(
                                &jid,
                                ManagedExecStatus::Failed,
                                None,
                                0,
                                None,
                                Some(err_msg),
                                0,
                            );
                        }
                    });
                    let payload = Self::build_managed_detach_payload(
                        &rec,
                        self.managed_exec_coalesce_window_ms(),
                        grace_ms,
                        false,
                        0,
                        None,
                        Some(used_vault_sudo),
                    );
                    return ok_json(payload);
                }
                return Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &format!("failed to invoke zterm exec on `{device}`: {e}"),
                ));
            }
        };

        let child_pid = child.id();
        let sink = LiveOutputCapture::new_in_memory(secrets.clone());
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

        let wait_err_prefix = format!("zterm wait failed on `{device}`");
        let phase1 = await_child_phase1(
            &mut child,
            wait_mode,
            total_timeout_ms,
            grace_ms,
            None,
            &wait_err_prefix,
        )
        .await;

        match phase1 {
            Phase1WaitOutcome::Exited(status) => {
                drain_pipe_pump(&mut out_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                drain_pipe_pump(&mut err_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                let (raw_stdout, raw_stderr) = sink.take_sync_streams().await;
                let parsed = parse_zterm_exec_json_output(&raw_stdout, &raw_stderr, status.code());
                let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                let stdout = ha_operators::vault_op::redact_secrets_from_output(
                    &parsed.stdout,
                    &secret_refs,
                );
                let stderr = ha_operators::vault_op::redact_secrets_from_output(
                    &parsed.stderr,
                    &secret_refs,
                );
                let message = parsed
                    .message
                    .as_deref()
                    .map(|m| ha_operators::vault_op::redact_secrets_from_output(m, &secret_refs));
                let payload = json!({
                    "ok": parsed.ok,
                    "device": parsed.device.as_deref().unwrap_or(device),
                    "deviceId": parsed.device_id.as_deref().unwrap_or(device),
                    "session": parsed.session.or(zterm_opts.session),
                    "cwd": parsed.cwd.or(zterm_opts.cwd),
                    "shellKind": zterm_opts.shell_kind.as_str(),
                    "usedVaultSudo": used_vault_sudo,
                    "exitCode": parsed.exit_code,
                    "timedOut": parsed.timed_out,
                    "durationMs": t0.elapsed().as_millis() as u64,
                    "timeoutSecs": timeout_secs_for_record,
                    "defaultTimeoutSecs": default_secs,
                    "maxTimeoutSecs": MAX_MANAGED_EXEC_TIMEOUT_SECS,
                    "stdout": stdout,
                    "stderr": stderr,
                    "message": message,
                });
                if parsed.ok {
                    ok_json(payload)
                } else {
                    Err(payload.to_string())
                }
            }
            Phase1WaitOutcome::TimedOut | Phase1WaitOutcome::TurnAborted | Phase1WaitOutcome::WaitError(_) => {
                out_pump.abort();
                err_pump.abort();
                if let Err(err) = stop_process_group(&mut child, child_pid).await {
                    eprintln!("[ha-runtime][managed_exec] remote phase1 stop_process_group failed: {err}");
                }
                let msg = match phase1 {
                    Phase1WaitOutcome::TimedOut => {
                        format!(
                            "remote.exec on `{device}` timed out after {}s (defaultTimeoutSecs={default_secs}, maxTimeoutSecs={MAX_MANAGED_EXEC_TIMEOUT_SECS}; pass timeoutSec to extend)",
                            total_timeout_ms / 1000
                        )
                    }
                    Phase1WaitOutcome::WaitError(e) => e,
                    _ => format!("remote.exec on `{device}` aborted"),
                };
                Err(ha_operators::fsm::format_agent_error(
                    AgentErrorCode::OperationFailed,
                    &msg,
                ))
            }
            Phase1WaitOutcome::GraceElapsed => {
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                if let Err(err) = sink.attach_log_file(&log_path).await {
                    out_pump.abort();
                    err_pump.abort();
                    if let Err(stop_err) = stop_process_group(&mut child, child_pid).await {
                        eprintln!("[ha-runtime][managed_exec] remote stop_process_group after attach_log_file error failed: {stop_err}");
                    }
                    return Err(ha_operators::fsm::format_agent_error(
                        AgentErrorCode::OperationFailed,
                        &err,
                    ));
                }
                let initial_preview = sink.current_preview().await;
                let (job_abort_tx, mut job_abort_rx) = watch::channel(false);
                let (job_timeout_tx, mut job_timeout_rx) = watch::channel(timeout_secs_for_record);
                let rec = self.build_and_register_managed_job(
                    &job_id,
                    &log_path,
                    ManagedJobSeed::remote(task_id, holder, raw_cmd, device, purpose, timeout_secs_for_record, wake_policy),
                    initial_preview.clone(),
                    job_abort_tx,
                    Some(job_timeout_tx),
                );

                let rt = Arc::clone(self);
                let device_owned = device.to_string();
                let job_id_owned = job_id.clone();

                tokio::spawn(async move {
                    let mut current_timeout_secs = timeout_secs_for_record;
                    let mut deadline = tokio::time::Instant::from_std(t0)
                        + Duration::from_millis(total_timeout_ms);
                    let mut timeout_rx_open = true;
                    let wait_res = loop {
                        tokio::select! {
                            biased;
                            _ = wait_for_abort_watch(&mut job_abort_rx) => break Err((
                                ManagedExecStatus::Cancelled,
                                format!("远端托管命令（{device_owned}）已被取消或终止"),
                            )),
                            changed = job_timeout_rx.changed(), if timeout_rx_open => {
                                if changed.is_err() {
                                    timeout_rx_open = false;
                                    continue;
                                }
                                current_timeout_secs = *job_timeout_rx.borrow();
                                deadline = tokio::time::Instant::from_std(t0)
                                    + Duration::from_secs(current_timeout_secs);
                                if deadline <= tokio::time::Instant::now() {
                                    break Err((
                                        ManagedExecStatus::TimedOut,
                                        format!(
                                            "remote.exec on `{device_owned}` timed out after {current_timeout_secs}s (default {DEFAULT_MANAGED_EXEC_TIMEOUT_SECS}s, max {MAX_MANAGED_EXEC_TIMEOUT_SECS}s; call exec.status(jobId=\"{job_id_owned}\") for logTail)"
                                        ),
                                    ));
                                }
                            }
                            _ = tokio::time::sleep_until(deadline) => break Err((
                                ManagedExecStatus::TimedOut,
                                format!(
                                    "remote.exec on `{device_owned}` timed out after {current_timeout_secs}s (default {DEFAULT_MANAGED_EXEC_TIMEOUT_SECS}s, max {MAX_MANAGED_EXEC_TIMEOUT_SECS}s; call exec.status(jobId=\"{job_id_owned}\") for logTail)"
                                ),
                            )),
                            status = child.wait() => break match status {
                                Ok(st) => Ok(st),
                                Err(e) => Err((ManagedExecStatus::Failed, format!("zterm wait failed on `{device_owned}`: {e}"))),
                            },
                        }
                    };
                    let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                    match wait_res {
                        Ok(status) => {
                            drain_pipe_pump(&mut out_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                            drain_pipe_pump(&mut err_pump, PIPE_DRAIN_AFTER_EXIT_MS).await;
                            let preview = sink.finish_preview().await;
                            let exit_code_raw = status.code();
                            let parsed_preview = preview
                                .as_deref()
                                .map(|p| parse_zterm_exec_json_output(p, "", exit_code_raw));
                            let effective_exit = parsed_preview
                                .as_ref()
                                .and_then(|p| p.exit_code)
                                .or(exit_code_raw);
                            let timed_out = parsed_preview
                                .as_ref()
                                .is_some_and(|p| p.timed_out)
                                || effective_exit == Some(124);
                            let succeeded = if let Some(ref p) = parsed_preview {
                                if p.parsed_json {
                                    p.ok
                                } else {
                                    status.success()
                                }
                            } else {
                                status.success()
                            };
                            let exit_plan = ha_operators::subjects::s4_execution::plan_managed_child_exit(
                                succeeded,
                                effective_exit,
                            );
                            let next_status = if timed_out {
                                ManagedExecStatus::TimedOut
                            } else {
                                exit_plan.status
                            };
                            let exit_code = exit_plan.exit_code;
                            let err = if timed_out {
                                Some(format!(
                                    "remote.exec on `{device_owned}` timed out after {timeout_secs_for_record}s"
                                ))
                            } else {
                                exit_plan.failed.then(|| {
                                    format!(
                                        "remote command on `{device_owned}` failed (exit code {})",
                                        exit_code.unwrap_or(-1)
                                    )
                                })
                            };
                            let clean_preview = parsed_preview.and_then(|p| {
                                if p.parsed_json {
                                    let mut combined = p.stdout;
                                    if !p.stderr.is_empty() {
                                        if !combined.is_empty() {
                                            combined.push('\n');
                                        }
                                        combined.push_str(&p.stderr);
                                    }
                                    let safe = ha_operators::vault_op::redact_secrets_from_output(
                                        &combined,
                                        &secret_refs,
                                    );
                                    (!safe.is_empty()).then_some(safe)
                                } else {
                                    preview
                                }
                            });
                            rt.complete_managed_exec_job(
                                &job_id_owned,
                                next_status,
                                exit_code,
                                t0.elapsed().as_millis() as u64,
                                clean_preview,
                                err,
                                0,
                            );
                        }
                        Err((next_status, reason)) => {
                            out_pump.abort();
                            err_pump.abort();
                            if let Err(err) = stop_process_group(&mut child, child_pid).await {
                                if !err.contains("No such process") {
                                    eprintln!("[ha-runtime][managed_exec] detached remote stop_process_group failed: {err}");
                                }
                            }
                            let safe_reason = ha_operators::vault_op::redact_secrets_from_output(
                                &reason,
                                &secret_refs,
                            );
                            sink.append_note(&format!("\n[terminated] {safe_reason}\n"))
                                .await;
                            let preview = sink.finish_preview().await;
                            rt.complete_managed_exec_job(
                                &job_id_owned,
                                next_status,
                                None,
                                t0.elapsed().as_millis() as u64,
                                preview,
                                Some(safe_reason),
                                0,
                            );
                        }
                    }
                });

                let payload = Self::build_managed_detach_payload(
                    &rec,
                    self.managed_exec_coalesce_window_ms(),
                    grace_ms,
                    !explicit_managed,
                    elapsed_ms,
                    initial_preview,
                    Some(used_vault_sudo),
                );
                ok_json(payload)
            }
        }
    }
}
