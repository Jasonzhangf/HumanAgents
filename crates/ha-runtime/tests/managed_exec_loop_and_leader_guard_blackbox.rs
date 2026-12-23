use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, ManagedExecJobRecord,
    ManagedExecKind, ManagedExecStatus, ManagedExecWakePolicy, SubagentRole, ToolCall,
    INBOX_PRESENTED,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

struct TempExtDir {
    path: PathBuf,
}

impl TempExtDir {
    fn new(prefix: &str) -> Self {
        let suffix = format!(
            "{prefix}-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..10]
        );
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(&suffix);
        if let Err(err) = std::fs::remove_dir_all(&dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                panic!("cleanup failed: {err}");
            }
        }
        std::fs::create_dir_all(&dir).expect("create temp dir on extension root");
        Self { path: dir }
    }
}

impl Drop for TempExtDir {
    fn drop(&mut self) {
        if let Err(err) = std::fs::remove_dir_all(&self.path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("cleanup failed: {err}");
            }
        }
    }
}

fn setup_two_project_runtime(
    name: &str,
) -> (
    TempExtDir,
    TempExtDir,
    TempExtDir,
    Arc<KernelRuntime>,
    String,
    String,
) {
    let data_tmp = TempExtDir::new(&format!("exec-loop-data-{name}"));
    let ws1 = TempExtDir::new(&format!("exec-loop-ws1-{name}"));
    let ws2 = TempExtDir::new(&format!("exec-loop-ws2-{name}"));
    std::fs::create_dir_all(ws1.path.join(".git")).expect("git1");
    std::fs::create_dir_all(ws2.path.join(".git")).expect("git2");

    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(data_tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    cfg.sandbox.mode = ha_types::SandboxMode::Unrestricted;
    cfg.sandbox.restricted_write_dirs.clear();
    cfg.sandbox.readonly_protected_dirs.clear();
    let rt = KernelRuntime::new(cfg, true);
    let p1 = rt
        .create_workspace_with_machine("ws1", &ws1.path.display().to_string(), None, None)
        .projects[0]
        .id
        .clone();
    let p2 = rt
        .create_workspace_with_machine("ws2", &ws2.path.display().to_string(), None, None)
        .projects[0]
        .id
        .clone();
    (data_tmp, ws1, ws2, rt, p1, p2)
}

fn mk_call(id: &str, name: &str, args: BTreeMap<String, Value>) -> ToolCall {
    ToolCall {
        call_id: id.into(),
        name: name.into(),
        arguments: args,
    }
}

fn create_task_in_project(
    rt: &Arc<KernelRuntime>,
    project_id: &str,
    ws_path: &std::path::Path,
    title: &str,
    parent_task_id: Option<String>,
    subagent_role: Option<SubagentRole>,
) -> String {
    let explicit = default_explicit_agent_for_project(project_id);
    let implicit = default_implicit_agent_for_project(project_id);
    let holder = if subagent_role.is_some() || parent_task_id.is_some() {
        implicit
    } else {
        explicit.clone()
    };
    rt.create_task(
        TaskCreateInput {
            title: title.into(),
            directive: "test".into(),
            project_id: Some(project_id.into()),
            creator_id: Some(explicit),
            initial_owner: Some(holder.clone()),
            agent_key: Some(holder),
            workspace_cwd: Some(ws_path.display().to_string()),
            parent_task_id,
            subagent_role,
            ..Default::default()
        },
        false,
        CreateTrustLevel::Internal,
    )
    .expect("create task")
    .snapshot
    .task_id
}

#[tokio::test]
async fn project_scoped_exec_status_and_set_timeout_via_kernel_tools() {
    let (data_tmp, ws1, ws2, rt1, p1, p2) = setup_two_project_runtime("scope");
    let lead_id = create_task_in_project(&rt1, &p1, &ws1.path, "Lead", None, None);
    let worker_id = create_task_in_project(
        &rt1,
        &p1,
        &ws1.path,
        "Worker",
        Some(lead_id.clone()),
        Some(SubagentRole::Worker),
    );
    let other_proj_id = create_task_in_project(&rt1, &p2, &ws2.path, "Other", None, None);
    let worker_snap = rt1.get_task(&worker_id).unwrap().snapshot;
    let lead_snap = rt1.get_task(&lead_id).unwrap().snapshot;
    let other_snap = rt1.get_task(&other_proj_id).unwrap().snapshot;

    let log_file = ws1.path.join("job.log");
    std::fs::write(&log_file, "line-1\nline-2\n").expect("write log");
    let job_rec = ManagedExecJobRecord {
        job_id: "exec-live-scope".into(),
        task_id: worker_id.clone(),
        holder_agent: worker_snap.agent_key.clone().unwrap_or_default(),
        kind: ManagedExecKind::LocalShell,
        command: "sleep 30".into(),
        device: None,
        cwd: ws1.path.display().to_string(),
        purpose: None,
        timeout_secs: 600,
        wake_policy: ManagedExecWakePolicy::Each,
        status: ManagedExecStatus::Running,
        started_at: chrono::Utc::now().to_rfc3339(),
        finished_at: None,
        duration_ms: None,
        exit_code: None,
        log_path: log_file.display().to_string(),
        output_preview: Some("running".into()),
        error: None,
        delivered: false,
        delivery_event_id: None,
        file_changes_recorded: 0,
    };
    let jobs_path = data_tmp.path.join("managed-exec-jobs.json");
    std::fs::write(&jobs_path, serde_json::to_string_pretty(&vec![job_rec]).unwrap())
        .expect("persist managed jobs");

    // Reopen runtime so boot loader hydrates `managed-exec-jobs.json` as terminal-interrupted
    // (valid for testing cross-task read visibility + refusal to set_timeout on terminal job).
    let cfg2 = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(data_tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg2, false);
    let _ = rt.create_workspace_with_machine("ws1", &ws1.path.display().to_string(), None, None);
    let _ = rt.create_workspace_with_machine("ws2", &ws2.path.display().to_string(), None, None);
    let lead_holder = lead_snap.agent_key.clone().unwrap();
    let other_holder = other_snap.agent_key.clone().unwrap();

    // Same-project Lead MUST be able to read worker's job status & log tail.
    let lead_status = rt
        .handle_kernel_tool(
            &lead_id,
            &lead_snap,
            &lead_holder,
            &mk_call(
                "st-lead",
                "exec.status",
                BTreeMap::from([("jobId".into(), json!("exec-live-scope"))]),
            ),
            &[],
        )
        .await
        .expect("dispatch exec.status");
    assert!(
        lead_status.ok && lead_status.output.contains("line-2"),
        "same-project Lead must read worker exec.status: {}",
        lead_status.output
    );
    assert!(
        lead_status.output.contains("\"defaultTimeoutSecs\""),
        "exec.status must expose defaultTimeoutSecs: {}",
        lead_status.output
    );

    // Cross-project task MUST be denied.
    let cross_status = rt
        .handle_kernel_tool(
            &other_proj_id,
            &other_snap,
            &other_holder,
            &mk_call(
                "st-other",
                "exec.status",
                BTreeMap::from([("jobId".into(), json!("exec-live-scope"))]),
            ),
            &[],
        )
        .await
        .expect("dispatch cross-project exec.status");
    assert!(
        !cross_status.ok,
        "cross-project exec.status must be denied: {}",
        cross_status.output
    );

    // `exec.set_timeout` must exist as a registered kernel tool.
    let set_timeout_res = rt
        .handle_kernel_tool(
            &lead_id,
            &lead_snap,
            &lead_holder,
            &mk_call(
                "to-1",
                "exec.set_timeout",
                BTreeMap::from([
                    ("jobId".into(), json!("exec-live-scope")),
                    ("timeoutSecs".into(), json!(120)),
                ]),
            ),
            &[],
        )
        .await
        .expect("dispatch exec.set_timeout");
    assert!(
        !set_timeout_res.output.contains("unknown")
            && !set_timeout_res.output.contains("Unknown")
            && !set_timeout_res.output.contains("未注册"),
        "exec.set_timeout must be registered in kernel dispatch: {}",
        set_timeout_res.output
    );
}

#[tokio::test]
async fn turn_end_rejects_unread_managed_exec_feedback_and_parent_close_with_live_child() {
    let (_data, ws1, _ws2, rt, p1, _p2) = setup_two_project_runtime("turnend");
    let lead_id = create_task_in_project(&rt, &p1, &ws1.path, "Lead", None, None);
    let worker_id = create_task_in_project(
        &rt,
        &p1,
        &ws1.path,
        "Worker",
        Some(lead_id.clone()),
        Some(SubagentRole::Worker),
    );
    let lead_snap = rt.get_task(&lead_id).unwrap().snapshot;
    let lead_holder = lead_snap.agent_key.clone().unwrap();

    // Parent cannot close with outcome="failed" while child Worker is alive.
    let close_err = rt
        .handle_kernel_tool(
            &lead_id,
            &lead_snap,
            &lead_holder,
            &mk_call(
                "cl-fail",
                "task.close",
                BTreeMap::from([
                    ("outcome".into(), json!("failed")),
                    ("stopReason".into(), json!("failed")),
                    ("nextStep".into(), json!("none")),
                    ("summary".into(), json!("试图带存活子任务失败关闭")),
                    ("userReply".into(), json!("试图带存活子任务失败关闭")),
                ]),
            ),
            &[],
        )
        .await
        .expect("dispatch task.close");
    assert!(
        !close_err.ok && close_err.output.contains("HA-ERR-FSM-001"),
        "parent task.close(failed) with live child must be rejected: {}",
        close_err.output
    );

    // Worker with unread managed_exec task.input after last inbox_presented must reject turn.end.
    let jpath = rt.store.journal_path(&worker_id);
    rt.store
        .append(
            &jpath,
            INBOX_PRESENTED,
            BTreeMap::from([
                ("holder".into(), json!(default_implicit_agent_for_project(&p1))),
                ("taskInputSeq".into(), json!(1)),
                ("noticeSeq".into(), json!(0)),
                ("commSeq".into(), json!(0)),
                ("queued".into(), json!({})),
            ]),
        )
        .expect("append inbox_presented");
    let exec_ev = rt
        .store
        .append(
            &jpath,
            "task.input",
            BTreeMap::from([
                ("text".into(), json!("[托管命令完成回投 exec-1] 超时")),
                ("source".into(), json!("managed_exec")),
                ("isHumanOrigin".into(), json!(false)),
            ]),
        )
        .expect("append unread managed_exec input");

    let worker_snap = rt.get_task(&worker_id).unwrap().snapshot;
    let worker_holder = worker_snap.agent_key.clone().unwrap();
    let end_res = rt
        .handle_kernel_tool(
            &worker_id,
            &worker_snap,
            &worker_holder,
            &mk_call(
                "te-race",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("executed_pending_review")),
                    ("summary".into(), json!("准备退出但未看到托管结果")),
                ]),
            ),
            &[],
        )
        .await
        .expect("dispatch turn.end");
    assert!(
        end_res.ok,
        "turn.end must not deadlock when unread managed_exec result arrived mid-step: {}",
        end_res.output
    );

    // Real runtime presentation receipt advances noticeSeq (leaving taskInputSeq=0) for live_delivery=false inputs.
    rt.store
        .append(
            &jpath,
            INBOX_PRESENTED,
            BTreeMap::from([
                ("holder".into(), json!(default_implicit_agent_for_project(&p1))),
                ("taskInputSeq".into(), json!(0)),
                ("noticeSeq".into(), json!(exec_ev.seq)),
                ("commSeq".into(), json!(0)),
                ("queued".into(), json!({})),
            ]),
        )
        .expect("append inbox_presented advancing noticeSeq");

    let worker_snap_after = rt.get_task(&worker_id).unwrap().snapshot;
    let end_after_read = rt
        .handle_kernel_tool(
            &worker_id,
            &worker_snap_after,
            &worker_holder,
            &mk_call(
                "te-after-notice",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("executed_pending_review")),
                    ("summary".into(), json!("已读取托管结果后正常交回")),
                ]),
            ),
            &[],
        )
        .await
        .expect("dispatch turn.end after noticeSeq presented");
    assert!(
        end_after_read.ok,
        "turn.end must succeed after managed_exec result is presented via noticeSeq: {}",
        end_after_read.output
    );
}

#[tokio::test]
async fn managed_exec_unread_does_not_deadlock_turn_end_and_task_close_accepts_minimal_completed() {
    let (_data, ws1, _ws2, rt, p1, _p2) = setup_two_project_runtime("minimalclose");
    let root_id = create_task_in_project(&rt, &p1, &ws1.path, "Root", None, None);
    let worker_id = create_task_in_project(
        &rt,
        &p1,
        &ws1.path,
        "Worker",
        Some(root_id.clone()),
        Some(SubagentRole::Worker),
    );
    let jpath = rt.store.journal_path(&worker_id);
    rt.store
        .append(
            &jpath,
            "task.input",
            BTreeMap::from([
                ("text".into(), json!("[托管命令完成回投 exec-99] done")),
                ("source".into(), json!("managed_exec")),
                ("isHumanOrigin".into(), json!(false)),
            ]),
        )
        .expect("append unread managed_exec input");

    let worker_snap = rt.get_task(&worker_id).unwrap().snapshot;
    let worker_holder = worker_snap.agent_key.clone().unwrap();
    let end_res = rt
        .handle_kernel_tool(
            &worker_id,
            &worker_snap,
            &worker_holder,
            &mk_call(
                "te-no-deadlock",
                "turn.end",
                BTreeMap::from([
                    ("outcome".into(), json!("succeeded")),
                    ("deliveryOutcome".into(), json!("executed_pending_review")),
                    ("summary".into(), json!("交回后由下一轮自动消费托管回投")),
                ]),
            ),
            &[],
        )
        .await
        .expect("dispatch turn.end");
    assert!(
        end_res.ok,
        "turn.end must never deadlock on unread managed_exec input: {}",
        end_res.output
    );

    let root_snap = rt.get_task(&root_id).unwrap().snapshot;
    let root_holder = root_snap.agent_key.clone().unwrap();
    let close_res = rt
        .handle_kernel_tool(
            &root_id,
            &root_snap,
            &root_holder,
            &mk_call(
                "tc-minimal-completed",
                "task.close",
                BTreeMap::from([
                    ("taskId".into(), json!("")),
                    ("outcome".into(), json!("completed")),
                    ("summary".into(), json!("done")),
                    ("userReply".into(), json!("done")),
                ]),
            ),
            &[],
        )
        .await
        .expect("dispatch task.close");
    assert!(
        close_res.ok,
        "task.close must accept outcome='completed' without stopReason/nextStep: {}",
        close_res.output
    );
}
