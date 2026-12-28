use super::capture::*;
use super::exec_types::*;
use super::*;
use crate::dispatch::{err_text, DispatchArgsExt};
use std::future::Future;
use std::sync::Arc;

pub(crate) struct ManagedAsyncToolRequest<'a> {
    pub(crate) task_id: &'a str,
    pub(crate) holder: &'a str,
    pub(crate) kind: ManagedExecKind,
    pub(crate) command_label: String,
    pub(crate) device: Option<String>,
    pub(crate) cwd: String,
    pub(crate) purpose: Option<String>,
    pub(crate) explicit_managed: bool,
    pub(crate) wake_policy: ManagedExecWakePolicy,
    pub(crate) default_timeout_secs: u64,
    pub(crate) explicit_timeout_secs: Option<u64>,
}

/// Parses optional `managed`, `wakePolicy`/`wake_policy`, and `timeoutSecs`/`timeoutSec`/`timeout_sec`
/// flags shared by all long-running kernel tools routed through `execute_managed_async_tool`.
pub(crate) fn parse_managed_tool_opts(
    ctx: &KernelToolCtx<'_>,
) -> Result<(bool, ManagedExecWakePolicy, Option<u64>), String> {
    let explicit_managed = ctx.args.bool_or("managed", false);
    let wake_policy_raw = ctx.args.opt_str_any(&["wakePolicy", "wake_policy"]);
    let wake_policy = ha_operators::fsm::parse_managed_exec_wake_policy(wake_policy_raw)
        .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
    let explicit_timeout_secs = ctx
        .args
        .alias_u64(&["timeoutSecs", "timeoutSec", "timeout_sec"]);
    Ok((explicit_managed, wake_policy, explicit_timeout_secs))
}

async fn write_managed_tool_log(log_path: &std::path::Path, text: &str) -> Option<String> {
    match LiveOutputCapture::create_with_log_file(log_path, Vec::new()).await {
        Ok(sink) => {
            sink.append_note(text).await;
            sink.finish_preview().await
        }
        Err(err) => {
            eprintln!(
                "[ha-runtime][managed_exec] async tool log init failed ({}): {err}",
                log_path.display()
            );
            let truncated = pipeline_runtime::operators::parse_gate::truncate_chars(text, 2_000, "").0;
            (!truncated.trim().is_empty()).then_some(truncated)
        }
    }
}

fn spawn_detached_watcher(
    rt: Arc<KernelRuntime>,
    job_id: String,
    log_path: PathBuf,
    command_label: String,
    mut work_handle: tokio::task::JoinHandle<Result<String, String>>,
    t0: std::time::Instant,
    initial_timeout_secs: u64,
    mut job_abort_rx: watch::Receiver<bool>,
    mut timeout_rx: watch::Receiver<u64>,
) {
    tokio::spawn(async move {
        let mut current_timeout_secs = initial_timeout_secs.max(MIN_MANAGED_EXEC_TIMEOUT_SECS);
        let deadline_sleep = tokio::time::sleep_until(
            tokio::time::Instant::from_std(t0) + Duration::from_secs(current_timeout_secs),
        );
        tokio::pin!(deadline_sleep);

        let mut timeout_rx_open = true;
        loop {
            tokio::select! {
                biased;
                _ = wait_for_abort_watch(&mut job_abort_rx) => {
                    work_handle.abort();
                    let note = format!("[cancelled] managed tool `{command_label}` cancelled\n");
                    let preview = write_managed_tool_log(&log_path, &note).await;
                    rt.complete_managed_exec_job(
                        &job_id,
                        ManagedExecStatus::Cancelled,
                        None,
                        t0.elapsed().as_millis() as u64,
                        preview,
                        Some("cancelled".to_string()),
                        0,
                    );
                    break;
                }
                joined = &mut work_handle => {
                    let elapsed_ms = t0.elapsed().as_millis() as u64;
                    match joined {
                        Ok(Ok(out)) => {
                            let preview = write_managed_tool_log(&log_path, &out).await;
                            let preview = preview.map(|p| pipeline_runtime::operators::parse_gate::truncate_chars(&p, 2_000, "").0);
                            rt.complete_managed_exec_job(
                                &job_id,
                                ManagedExecStatus::Succeeded,
                                Some(0),
                                elapsed_ms,
                                preview,
                                None,
                                0,
                            );
                        }
                        Ok(Err(err)) => {
                            let preview = write_managed_tool_log(&log_path, &err).await;
                            let preview = preview.map(|p| pipeline_runtime::operators::parse_gate::truncate_chars(&p, 2_000, "").0);
                            rt.complete_managed_exec_job(
                                &job_id,
                                ManagedExecStatus::Failed,
                                Some(1),
                                elapsed_ms,
                                preview,
                                Some(err),
                                0,
                            );
                        }
                        Err(join_err) => {
                            let msg = format!("managed async tool panicked/cancelled: {join_err}");
                            let preview = write_managed_tool_log(&log_path, &msg).await;
                            rt.complete_managed_exec_job(
                                &job_id,
                                ManagedExecStatus::Failed,
                                None,
                                elapsed_ms,
                                preview,
                                Some(msg),
                                0,
                            );
                        }
                    }
                    break;
                }
                _ = &mut deadline_sleep => {
                    work_handle.abort();
                    let msg = format!(
                        "managed tool `{command_label}` timed out after {current_timeout_secs}s"
                    );
                    let note = format!("[timed_out] {msg}\n");
                    let preview = write_managed_tool_log(&log_path, &note).await;
                    rt.complete_managed_exec_job(
                        &job_id,
                        ManagedExecStatus::TimedOut,
                        None,
                        t0.elapsed().as_millis() as u64,
                        preview,
                        Some(msg),
                        0,
                    );
                    break;
                }
                changed = timeout_rx.changed(), if timeout_rx_open => {
                    match changed {
                        Ok(()) => {
                            current_timeout_secs =
                                (*timeout_rx.borrow()).clamp(MIN_MANAGED_EXEC_TIMEOUT_SECS, MAX_MANAGED_EXEC_TIMEOUT_SECS);
                            deadline_sleep.as_mut().reset(
                                tokio::time::Instant::from_std(t0)
                                    + Duration::from_secs(current_timeout_secs),
                            );
                        }
                        Err(_) => {
                            timeout_rx_open = false;
                        }
                    }
                }
            }
        }
    });
}

impl KernelRuntime {
    /// Unified two-phase sync-grace / async-detach execution engine for any long-running async
    /// kernel tool (`browser.takeover`, `browser.op`, `mcp.call`, `cua.*`, `image.generate`,
    /// `node.upgrade`, `file.*`, `vscreen.*`).
    pub(crate) async fn execute_managed_async_tool<F>(
        self: &Arc<Self>,
        req: ManagedAsyncToolRequest<'_>,
        work: F,
    ) -> Result<String, String>
    where
        F: Future<Output = Result<String, String>> + Send + 'static,
    {
        let grace_ms = self.exec_sync_grace_ms();
        let total_timeout_ms = ha_operators::fsm::resolve_exec_total_timeout_ms(
            None,
            req.explicit_timeout_secs,
            req.default_timeout_secs.saturating_mul(1_000),
        );
        let timeout_secs_for_record = ha_operators::fsm::resolve_managed_exec_timeout_secs(
            Some(total_timeout_ms),
            req.explicit_timeout_secs,
        );
        let wait_mode = evaluate_exec_wait_mode(ExecWaitModeFacts {
            explicit_managed: req.explicit_managed,
            zero_sync_grace: grace_ms == 0,
            total_timeout_within_grace: total_timeout_ms <= grace_ms,
        })
        .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;

        match wait_mode {
            ExecWaitMode::ImmediateAsyncDetach => {
                let t0 = std::time::Instant::now();
                let mut work_handle = tokio::spawn(work);
                let fast_grace =
                    grace_ms.min(ha_operators::fsm::EXPLICIT_MANAGED_FAST_FAIL_GRACE_MS);
                if fast_grace > 0 {
                    match tokio::time::timeout(Duration::from_millis(fast_grace), &mut work_handle)
                        .await
                    {
                        Ok(Ok(res)) => return res,
                        Ok(Err(join_err)) => {
                            return Err(err_text(
                                AgentErrorCode::OperationFailed,
                                &format!(
                                    "managed async tool `{}` panicked/cancelled: {join_err}",
                                    req.command_label
                                ),
                            ));
                        }
                        Err(_elapsed) => {}
                    }
                }
                let detached_after_ms = t0.elapsed().as_millis() as u64;
                let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                let (job_abort_tx, job_abort_rx) = watch::channel(false);
                let (timeout_tx, timeout_rx) = watch::channel(timeout_secs_for_record);
                let cmd_label = req.command_label.clone();
                let rec = self.build_and_register_managed_job(
                    &job_id,
                    &log_path,
                    ManagedJobSeed {
                        task_id: req.task_id,
                        holder: req.holder,
                        kind: req.kind,
                        command: req.command_label,
                        device: req.device,
                        cwd: req.cwd,
                        purpose: req.purpose,
                        timeout_secs: timeout_secs_for_record,
                        wake_policy: req.wake_policy,
                    },
                    None,
                    job_abort_tx,
                    Some(timeout_tx),
                );
                spawn_detached_watcher(
                    Arc::clone(self),
                    job_id,
                    log_path,
                    cmd_label,
                    work_handle,
                    t0,
                    timeout_secs_for_record,
                    job_abort_rx,
                    timeout_rx,
                );
                let payload = Self::build_managed_detach_payload(
                    &rec,
                    self.managed_exec_coalesce_window_ms(),
                    grace_ms,
                    false,
                    detached_after_ms,
                    None,
                    None,
                );
                ok_json(payload)
            }
            ExecWaitMode::BoundedSyncOnly => {
                match tokio::time::timeout(Duration::from_millis(total_timeout_ms), work).await {
                    Ok(res) => res,
                    Err(_) => Err(err_text(
                        AgentErrorCode::OperationFailed,
                        &format!(
                            "managed tool `{}` timed out after {}ms",
                            req.command_label, total_timeout_ms
                        ),
                    )),
                }
            }
            ExecWaitMode::SyncGraceThenAutoDetach => {
                let t0 = std::time::Instant::now();
                let mut work_handle = tokio::spawn(work);
                let grace_sleep = tokio::time::sleep(Duration::from_millis(grace_ms));
                tokio::pin!(grace_sleep);
                tokio::select! {
                    biased;
                    joined = &mut work_handle => {
                        match joined {
                            Ok(res) => res,
                            Err(join_err) => Err(err_text(
                                AgentErrorCode::OperationFailed,
                                &format!(
                                    "managed tool `{}` panicked/cancelled: {join_err}",
                                    req.command_label
                                ),
                            )),
                        }
                    }
                    _ = &mut grace_sleep => {
                        let detached_after_ms = t0.elapsed().as_millis() as u64;
                        let (job_id, log_path) = self.alloc_managed_job_id_and_log_path();
                        let (job_abort_tx, job_abort_rx) = watch::channel(false);
                        let (timeout_tx, timeout_rx) = watch::channel(timeout_secs_for_record);
                        let cmd_label = req.command_label.clone();
                        let rec = self.build_and_register_managed_job(
                            &job_id,
                            &log_path,
                            ManagedJobSeed {
                                task_id: req.task_id,
                                holder: req.holder,
                                kind: req.kind,
                                command: req.command_label,
                                device: req.device,
                                cwd: req.cwd,
                                purpose: req.purpose,
                                timeout_secs: timeout_secs_for_record,
                                wake_policy: req.wake_policy,
                            },
                            None,
                            job_abort_tx,
                            Some(timeout_tx),
                        );
                        spawn_detached_watcher(
                            Arc::clone(self),
                            job_id,
                            log_path,
                            cmd_label,
                            work_handle,
                            t0,
                            timeout_secs_for_record,
                            job_abort_rx,
                            timeout_rx,
                        );
                        let payload = Self::build_managed_detach_payload(
                            &rec,
                            self.managed_exec_coalesce_window_ms(),
                            grace_ms,
                            true,
                            detached_after_ms,
                            None,
                            None,
                        );
                        ok_json(payload)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use crate::CreateTrustLevel;

    fn make_test_rt(prefix: &str, grace_ms: u64) -> (tempfile::TempDir, Arc<KernelRuntime>, String, String) {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(temp_root)
            .expect("create tempdir");
        let dir = tmp.path().to_path_buf();
        let ws_dir = dir.join("ws");
        std::fs::create_dir(&ws_dir).expect("create ws dir");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        rt.exec_sync_grace_ms.store(grace_ms, Ordering::Relaxed);
        let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
        let proj = rt.create_project(&ws.id, "Proj").unwrap();
        let holder = format!("{}:explicit", proj.id);
        let task = rt
            .create_task(
                TaskCreateInput {
                    project_id: Some(proj.id.clone()),
                    agent_key: Some(holder.clone()),
                    initial_owner: Some(holder.clone()),
                    creator_id: Some("user:web".into()),
                    title: "Managed test".into(),
                    directive: "test".into(),
                    parent_task_id: None,
                    subagent_role: None,
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create task");
        (tmp, rt, task.snapshot.task_id, holder)
    }

    #[tokio::test]
    async fn fast_async_tool_returns_inline_without_job_record() {
        let (_tmp, rt, task_id, holder) = make_test_rt("ha-me-fast-", 500);
        let out = rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: &task_id,
                    holder: &holder,
                    kind: ManagedExecKind::McpCall,
                    command_label: "mcp.call(demo.fast)".into(),
                    device: Some("demo".into()),
                    cwd: "mcp".into(),
                    purpose: None,
                    explicit_managed: false,
                    wake_policy: ManagedExecWakePolicy::Each,
                    default_timeout_secs: 60,
                    explicit_timeout_secs: None,
                },
                async { Ok(r#"{"fast":true}"#.to_string()) },
            )
            .await
            .expect("fast tool ok");
        assert_eq!(out, r#"{"fast":true}"#);
        assert!(rt.read_exec_pool().managed_exec_jobs.is_empty());
    }

    #[tokio::test]
    async fn slow_async_tool_detaches_persists_log_and_completes() {
        let (_tmp, rt, task_id, holder) = make_test_rt("ha-me-slow-", 60);
        let res = rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: &task_id,
                    holder: &holder,
                    kind: ManagedExecKind::ImageGenerate,
                    command_label: "image.generate(cat)".into(),
                    device: None,
                    cwd: "image".into(),
                    purpose: None,
                    explicit_managed: false,
                    wake_policy: ManagedExecWakePolicy::Each,
                    default_timeout_secs: 60,
                    explicit_timeout_secs: None,
                },
                async {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    Ok(r#"{"imagePath":"/tmp/cat.png"}"#.to_string())
                },
            )
            .await
            .expect("slow tool detached");
        let v: Value = serde_json::from_str(&res).unwrap();
        assert_eq!(v["autoDetached"], json!(true));
        let job_id = v["jobId"].as_str().unwrap().to_string();
        let log_path = v["logPath"].as_str().unwrap().to_string();

        // Wait for async completion.
        tokio::time::sleep(Duration::from_millis(350)).await;
        let rec = rt.read_exec_pool().managed_exec_jobs.get(&job_id).cloned().unwrap();
        assert_eq!(rec.status, ManagedExecStatus::Succeeded);
        assert_eq!(rec.kind, ManagedExecKind::ImageGenerate);
        let log_text = std::fs::read_to_string(&log_path).expect("log written");
        assert!(log_text.contains("cat.png"));
        let persisted = std::fs::read_to_string(rt.managed_exec_jobs_path()).expect("jobs file");
        assert!(persisted.contains(&job_id));
    }

    #[tokio::test]
    async fn explicit_managed_supports_live_set_timeout_and_cancel() {
        let (_tmp, rt, task_id, holder) = make_test_rt("ha-me-ctl-", 5_000);
        let res = rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: &task_id,
                    holder: &holder,
                    kind: ManagedExecKind::BrowserTakeover,
                    command_label: "browser.takeover(session=s1)".into(),
                    device: None,
                    cwd: "browser".into(),
                    purpose: Some("login".into()),
                    explicit_managed: true,
                    wake_policy: ManagedExecWakePolicy::Each,
                    default_timeout_secs: 300,
                    explicit_timeout_secs: None,
                },
                async {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    Ok("never".to_string())
                },
            )
            .await
            .expect("explicit managed ok");
        let v: Value = serde_json::from_str(&res).unwrap();
        assert_eq!(v["autoDetached"], json!(false));
        let job_id = v["jobId"].as_str().unwrap().to_string();

        let snap = rt.store.rebuild_task_snapshot(&task_id).unwrap();
        let set_res = rt
            .handle_kernel_tool(
                &task_id,
                &snap,
                &holder,
                &ToolCall {
                    call_id: "c-set".into(),
                    name: "exec.set_timeout".into(),
                    arguments: [
                        ("jobId".into(), json!(job_id)),
                        ("timeoutSecs".into(), json!(900)),
                    ]
                    .into_iter()
                    .collect(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(set_res.ok, "set_timeout failed: {}", set_res.output);
        assert_eq!(
            rt.read_exec_pool().managed_exec_jobs.get(&job_id).unwrap().timeout_secs,
            900
        );

        let cancel_res = rt
            .handle_kernel_tool(
                &task_id,
                &snap,
                &holder,
                &ToolCall {
                    call_id: "c-cancel".into(),
                    name: "exec.cancel".into(),
                    arguments: [("jobId".into(), json!(job_id))].into_iter().collect(),
                },
                &[],
            )
            .await
            .unwrap();
        assert!(cancel_res.ok, "cancel failed: {}", cancel_res.output);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            rt.read_exec_pool().managed_exec_jobs.get(&job_id).unwrap().status,
            ManagedExecStatus::Cancelled
        );
    }

    #[tokio::test]
    async fn browser_takeover_detaches_and_wakes_on_resume() {
        let (_tmp, rt, task_id, holder) = make_test_rt("ha-me-btk-", 60);
        let rt_wait = Arc::clone(&rt);
        let res = rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: &task_id,
                    holder: &holder,
                    kind: ManagedExecKind::BrowserTakeover,
                    command_label: "browser.takeover(session=s-resume)".into(),
                    device: None,
                    cwd: "browser".into(),
                    purpose: Some("captcha".into()),
                    explicit_managed: false,
                    wake_policy: ManagedExecWakePolicy::Each,
                    default_timeout_secs: 300,
                    explicit_timeout_secs: None,
                },
                async move {
                    let body = rt_wait
                        .browser_wait_takeover_resume("s-resume", 1800)
                        .await?;
                    serde_json::to_string(&body).map_err(|e| e.to_string())
                },
            )
            .await
            .expect("takeover detached");
        let v: Value = serde_json::from_str(&res).unwrap();
        let job_id = v["jobId"].as_str().unwrap().to_string();
        assert_eq!(v["kind"], json!("browser_takeover"));

        // Fire resume waiter.
        let waiters = rt
            .browser_bridge
            .pending_takeover_resumes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("s-resume")
            .expect("waiter registered");
        for tx in waiters {
            tx.send(ha_operators::browser_bridge_op::BrowserTakeoverResumedBody {
                device_id: "local".into(),
                session_id: "s-resume".into(),
                stream_target_id: "target-1".into(),
                url: Some("https://example.com".into()),
                title: Some("Example".into()),
                snapshot: Some("done".into()),
                lease_revision: 2,
            })
            .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let rec = rt.read_exec_pool().managed_exec_jobs.get(&job_id).cloned().unwrap();
        assert_eq!(rec.status, ManagedExecStatus::Succeeded);
        assert!(rec.output_preview.unwrap_or_default().contains("s-resume"));
    }

    #[tokio::test]
    async fn explicit_managed_fast_fails_synchronously_without_background_job() {
        let (_tmp, rt, task_id, holder) = make_test_rt("ha-me-fastfail-", 5_000);
        let res = rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: &task_id,
                    holder: &holder,
                    kind: ManagedExecKind::BrowserOp,
                    command_label: "browser.op(bad)".into(),
                    device: None,
                    cwd: "browser".into(),
                    purpose: Some("fastfail".into()),
                    explicit_managed: true,
                    wake_policy: ManagedExecWakePolicy::Each,
                    default_timeout_secs: 60,
                    explicit_timeout_secs: None,
                },
                async {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    Err("missing binary".to_string())
                },
            )
            .await;
        assert_eq!(res.unwrap_err(), "missing binary");
        assert!(
            rt.read_exec_pool().managed_exec_jobs.is_empty(),
            "fast-failing explicit_managed tool must not register a background job"
        );
    }

    #[tokio::test]
    async fn repeated_same_turn_exec_status_returns_soft_yield_reminder_and_resets_next_turn() {
        let (_tmp, rt, task_id, holder) = make_test_rt("ha-me-poll-", 60);
        let snap = rt.store.rebuild_task_snapshot(&task_id).unwrap();
        rt.store
            .append(
                &rt.store.journal_path(&task_id),
                "task.started",
                BTreeMap::new(),
            )
            .unwrap();

        let launch_res = rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: &task_id,
                    holder: &holder,
                    kind: ManagedExecKind::ImageGenerate,
                    command_label: "sleep(poll)".into(),
                    device: None,
                    cwd: "image".into(),
                    purpose: Some("poll-reminder".into()),
                    explicit_managed: true,
                    wake_policy: ManagedExecWakePolicy::Each,
                    default_timeout_secs: 60,
                    explicit_timeout_secs: None,
                },
                async {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    Ok(r#"{"done":true}"#.to_string())
                },
            )
            .await
            .expect("managed tool launched");
        let launch_val: Value = serde_json::from_str(&launch_res).unwrap();
        let job_id = launch_val["jobId"].as_str().unwrap().to_string();

        let call_status = |cid: &str| {
            let mut args = BTreeMap::new();
            args.insert("jobId".into(), json!(job_id));
            ToolCall {
                call_id: cid.into(),
                name: "exec.status".into(),
                arguments: args,
            }
        };

        // 1st exec.status in current turn -> ok, pollingDetected=false, no yieldReminder.
        let first = rt
            .handle_kernel_tool(&task_id, &snap, &holder, &call_status("c-poll-1"), &[])
            .await
            .expect("exec.status handled");
        let first_val: Value = serde_json::from_str(&first.output).unwrap();
        assert_eq!(first_val["ok"], json!(true));
        assert_eq!(first_val["pollingDetected"], json!(false));
        assert!(first_val.get("yieldReminder").is_none());

        // Record the 1st tool.call into the journal (as turn_loop does).
        rt.store
            .append(
                &rt.store.journal_path(&task_id),
                "tool.call",
                [
                    ("callId".into(), json!("c-poll-1")),
                    ("name".into(), json!("exec.status")),
                    ("args".into(), json!({"jobId": job_id})),
                ]
                .into_iter()
                .collect(),
            )
            .unwrap();

        // 2nd exec.status in same turn -> ok=true, pollingDetected=true, yieldReminder present.
        let second = rt
            .handle_kernel_tool(&task_id, &snap, &holder, &call_status("c-poll-2"), &[])
            .await
            .expect("exec.status handled");
        let second_val: Value = serde_json::from_str(&second.output).unwrap();
        assert_eq!(second_val["ok"], json!(true));
        assert_eq!(second_val["pollingDetected"], json!(true));
        assert!(
            second_val["yieldReminder"]
                .as_str()
                .is_some_and(|s| s.contains("turn.end")),
            "expected soft yieldReminder, got: {second_val}"
        );

        // New turn boundary (`task.started`) resets repeat detection.
        rt.store
            .append(
                &rt.store.journal_path(&task_id),
                "task.started",
                BTreeMap::new(),
            )
            .unwrap();
        let next_turn = rt
            .handle_kernel_tool(&task_id, &snap, &holder, &call_status("c-poll-3"), &[])
            .await
            .expect("exec.status handled");
        let next_val: Value = serde_json::from_str(&next_turn.output).unwrap();
        assert_eq!(next_val["ok"], json!(true));
        assert_eq!(next_val["pollingDetected"], json!(false));
        assert!(next_val.get("yieldReminder").is_none());

        // Cleanup launched managed job.
        let mut cancel_args = BTreeMap::new();
        cancel_args.insert("jobId".into(), json!(job_id));
        let _ = rt
            .handle_kernel_tool(
                &task_id,
                &snap,
                &holder,
                &ToolCall {
                    call_id: "c-cancel".into(),
                    name: "exec.cancel".into(),
                    arguments: cancel_args,
                },
                &[],
            )
            .await;
    }
}
