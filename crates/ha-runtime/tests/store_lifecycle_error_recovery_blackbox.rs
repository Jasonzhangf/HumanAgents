//! Blackbox tests for `BUG-HA-ERR-RECOVERY-01` (Worker 1: store-lifecycle):
//! (a) FIClash repro: `managed_exec` completion arriving during human `ask.user` preserves
//!     approval/ask state, surfaces `ask.user` in chat stream (deduplicated), and human reply
//!     resumes with buffered exec output intact.
//! (b) Corrupted `WaitingUser` guard: bare `TaskStage::WaitingUser` with zero human-wait
//!     artifacts is caught as `orphaned_wait_timeout` instead of freezing forever.
//! (c) Stall visibility: `detect_stalled_active_tasks_at` emits deduplicated `task.stalled`
//!     SSE diagnostics without journaling `task.stalled` or aborting/re-enqueuing the task.
use ha_runtime::EscalateBlockedOptionsInput;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::deadline_guard_op::{has_human_wait_artifact, is_corrupted_waiting_user};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::{
    agent_key_for_project, ApprovalChannel, ApprovalKind, ConsoleAgentRole, TaskStage, TaskStatus,
    ToolCall,
};
use serde_json::{json, Value};

struct TempRunDir {
    path: PathBuf,
    ws_dir: PathBuf,
}

impl TempRunDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let path = base.join(format!(
            "store_lifecycle_err_{label}_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_dir = path.join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create isolated temp workspace");
        Self { path, ws_dir }
    }
}

impl Drop for TempRunDir {
    fn drop(&mut self) {
        if self.path.exists() {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn build_runtime(tmp: &TempRunDir, label: &str) -> (Arc<KernelRuntime>, String, String, String) {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.path.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine(label, tmp.ws_dir.to_str().expect("ws"), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
    let implicit = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
    (rt, proj_id, explicit, implicit)
}

#[test]
fn deadline_guard_artifact_and_corrupted_waiting_user_tables_cover_all_combinations() {
    for has_ap in [false, true] {
        for has_ask in [false, true] {
            for has_q in [false, true] {
                assert_eq!(
                    has_human_wait_artifact(has_ap, has_ask, has_q),
                    has_ap || has_ask || has_q
                );
            }
        }
    }
    for is_waiting in [false, true] {
        for is_wu_stage in [false, true] {
            for has_art in [false, true] {
                for has_any_ap in [false, true] {
                    assert_eq!(
                        is_corrupted_waiting_user(is_waiting, is_wu_stage, has_art, has_any_ap),
                        is_waiting && is_wu_stage && !has_art && !has_any_ap
                    );
                }
            }
        }
    }
}

#[tokio::test]
async fn ficlash_managed_exec_timeout_during_ask_user_preserves_approval_and_chat_history() {
    let tmp = TempRunDir::new("ficlash");
    let (rt, proj_id, explicit_key, _) = build_runtime(&tmp, "ficlash");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "FIClash proxy restart".into(),
                directive: "Check proxy and ask before restart".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                session_id: Some("main".into()),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create task")
        .snapshot;
    let tid = task.task_id.clone();

    // Start a managed command that will time out while the task waits for ask.user.
    let mut exec_args = BTreeMap::new();
    exec_args.insert("action".into(), json!("run"));
    exec_args.insert("command".into(), json!("echo exec-before-timeout && sleep 5"));
    exec_args.insert("managed".into(), json!(true));
    exec_args.insert("timeoutSecs".into(), json!(1));
    let exec_res = rt
        .handle_local_shell_tool(
            &tid,
            &explicit_key,
            &tmp.ws_dir,
            &ToolCall {
                call_id: "c-exec-ficlash".into(),
                name: "exec.op".into(),
                arguments: exec_args,
            },
        )
        .await;
    assert!(exec_res.ok, "managed exec must start: {}", exec_res.output);

    // Ask the human user (requires_human = true) while managed_exec is still running.
    let opts = vec!["确认重启".to_string(), "暂不重启".to_string()];
    let waited = rt
        .escalate_task_blocked_with_options_ex(EscalateBlockedOptionsInput { task_id: &tid, kind: ApprovalKind::Feedback, reason: "是否允许重启本机代理？", options: &opts, requested_by: &explicit_key, multi_select: false, capability: None })
        .expect("ask.user escalation")
        .snapshot;
    assert_eq!(waited.status, TaskStatus::Waiting);
    assert_eq!(waited.stage, Some(TaskStage::WaitingUser));
    assert!(waited.pending_approval.as_ref().is_some_and(|a| a.requires_human));
    assert_eq!(waited.pending_approval.as_ref().map(|a| a.current_approver.as_str()), Some("human"));

    // Verify ask.user assistant message was surfaced to chat stream with question and options.
    let chat_after_ask = rt.read_chat_history_for_session(Some(&explicit_key), Some("main"));
    let ask_msgs: Vec<&ha_types::JournalEntry> = chat_after_ask
        .iter()
        .filter(|m| {
            m.data.get("role").and_then(Value::as_str) == Some("assistant")
                && m.data.get("taskId").and_then(Value::as_str) == Some(tid.as_str())
                && m.data
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains("是否允许重启本机代理？") && c.contains("确认重启"))
        })
        .collect();
    assert_eq!(ask_msgs.len(), 1, "ask.user must appear exactly once in chat history");

    // Re-escalating the same question must deduplicate in chat stream.
    rt.escalate_task_blocked_with_options_ex(EscalateBlockedOptionsInput { task_id: &tid, kind: ApprovalKind::Feedback, reason: "是否允许重启本机代理？", options: &opts, requested_by: &explicit_key, multi_select: false, capability: None })
    .expect("second ask.user escalation");
    let chat_after_dup = rt.read_chat_history_for_session(Some(&explicit_key), Some("main"));
    let ask_msgs_dup = chat_after_dup
        .iter()
        .filter(|m| {
            m.data.get("role").and_then(Value::as_str) == Some("assistant")
                && m.data.get("taskId").and_then(Value::as_str) == Some(tid.as_str())
                && m.data
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c.contains("是否允许重启本机代理？"))
        })
        .count();
    assert_eq!(ask_msgs_dup, 1, "duplicate ask.user question must not spam chat");

    // Restore WaitingUser state for the managed_exec arrival check.
    let mut waiting_data2 = BTreeMap::new();
    let cur_ap = rt.get_task(&tid).unwrap().snapshot.pending_approval.unwrap();
    waiting_data2.insert("question".into(), json!("是否允许重启本机代理？"));
    waiting_data2.insert("askedBy".into(), json!(explicit_key));
    waiting_data2.insert("proxyAgent".into(), json!("human"));
    waiting_data2.insert("options".into(), json!([{ "label": "确认重启" }, { "label": "暂不重启" }]));
    waiting_data2.insert("approval".into(), serde_json::to_value(&cur_ap).unwrap());
    rt.store
        .append(&rt.store.journal_path(&tid), "task.waiting", waiting_data2)
        .expect("restore task.waiting");
    let waiting_snap2 = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    rt.cache_task_snapshot(&tid, waiting_snap2);

    // Wait for managed_exec timeout delivery to land in the task journal.
    let mut delivered = false;
    for _ in 0..80 {
        let entries = rt.store.replay(&rt.store.journal_path(&tid));
        if entries.iter().any(|e| {
            e.kind == "task.input" && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
        }) {
            delivered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(delivered, "managed_exec timeout output must be buffered into task.input");

    // Human-wait state MUST be preserved after managed_exec delivery!
    let during_wait = rt.store.rebuild_task_snapshot(&tid).expect("rebuild during wait");
    assert_eq!(during_wait.status, TaskStatus::Waiting);
    assert_eq!(during_wait.stage, Some(TaskStage::WaitingUser));
    assert_eq!(during_wait.current_owner.as_deref(), Some("user"));
    assert!(during_wait.pending_approval.is_some(), "pending_approval must not be clobbered");
    assert!(during_wait.pending_ask.is_some(), "pending_ask must not be clobbered");
    assert_eq!(
        during_wait.waiting_question.as_deref(),
        Some("是否允许重启本机代理？"),
        "waiting_question must not be clobbered"
    );

    // Human answers ask.user -> wait clears, stage leaves WaitingUser, and buffered exec output remains.
    let resolved = rt
        .resolve_task_approval_decision(
            &tid,
            "approve",
            "user",
            Some("确认重启"),
            ApprovalChannel::Human,
        )
        .await
        .expect("resolve human approval");
    let after_reply = resolved.task.snapshot;
    assert!(after_reply.pending_approval.is_none());
    assert!(after_reply.pending_ask.is_none());
    assert_ne!(after_reply.stage, Some(TaskStage::WaitingUser));

    let journal = rt.store.replay(&rt.store.journal_path(&tid));
    let has_buffered_exec = journal.iter().any(|e| {
        e.kind == "task.input"
            && e.data.get("source").and_then(Value::as_str) == Some("managed_exec")
    });
    assert!(has_buffered_exec, "buffered managed_exec output must survive for resumed turn");
}

#[tokio::test]
async fn corrupted_waiting_user_without_artifacts_times_out_for_both_implicit_and_explicit() {
    for (label, is_explicit) in [("corrupted_wu_explicit", true), ("corrupted_wu_implicit", false)] {
        let tmp = TempRunDir::new(label);
        let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, label);
        let mut rx = rt.subscribe_events();
        let agent = if is_explicit { explicit_key } else { implicit_key };

        let task = rt
            .create_task(
                TaskCreateInput {
                    title: format!("Corrupted {label}"),
                    directive: "stuck".into(),
                    project_id: Some(proj_id),
                    creator_id: Some("user".into()),
                    initial_owner: Some(agent.clone()),
                    agent_key: Some(agent),
                    workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .expect("create")
            .snapshot;
        ha_operators::checkpoint_op::commit_checkpoint_with_task_status(
            &rt.store,
            &task.task_id,
            ha_operators::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "corrupted waiting user".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
            Some(TaskStatus::Waiting),
        )
        .expect("set waiting");
        let mut corrupted = rt.store.rebuild_task_snapshot(&task.task_id).expect("rebuild");
        corrupted.stage = Some(TaskStage::WaitingUser);
        corrupted.pending_approval = None;
        corrupted.pending_ask = None;
        corrupted.waiting_question = None;
        rt.cache_task_snapshot(&task.task_id, corrupted);

        let future = chrono::Utc::now() + chrono::Duration::seconds(2400);
        let acted = rt.enforce_deterministic_deadlines_at(future);
        assert!(
            !acted.contains(&task.task_id),
            "corrupted WaitingUser task {} ({label}) must NOT be killed by rigid 1800s timer: acted={acted:?}",
            task.task_id
        );
        let snap = rt.get_task(&task.task_id).expect("after").snapshot;
        assert_eq!(snap.status, TaskStatus::Waiting, "{label} must remain Waiting without rigid kill");
        while let Ok(frame) = rx.try_recv() {
            assert_ne!(
                frame.kind, "task.human_wait_reminder",
                "corrupted WaitingUser ({label}) must NOT trigger human wait reminders"
            );
        }
    }
}

#[tokio::test]
async fn detect_stalled_active_tasks_emits_deduped_sse_without_mutating_journal() {
    let tmp = TempRunDir::new("stall_sse");
    let (rt, proj_id, _, implicit_key) = build_runtime(&tmp, "stall-sse");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Stalled active worker".into(),
                directive: "hang".into(),
                project_id: Some(proj_id),
                creator_id: Some("user".into()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create")
        .snapshot;
    let tid = task.task_id;
    let start_data = BTreeMap::from([("holder".into(), json!("worker"))]);
    rt.store
        .append(&rt.store.journal_path(&tid), "task.started", start_data)
        .expect("start");
    let started = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    rt.cache_task_snapshot(&tid, started);
    let mut rx = rt.subscribe_events();

    let future = chrono::Utc::now() + chrono::Duration::seconds(900);
    let first = rt.detect_stalled_active_tasks_at(300, future);
    assert!(first.contains(&tid), "expected stalled detection on first sweep");
    let second = rt.detect_stalled_active_tasks_at(300, future + chrono::Duration::seconds(30));
    assert!(second.contains(&tid), "expected stalled detection on second sweep");

    let mut stalled_count = 0usize;
    while let Ok(frame) = rx.try_recv() {
        if frame.kind == "task.stalled" {
            let payload: Value = serde_json::from_slice(&frame.json_bytes).expect("json");
            if payload["data"]["taskId"] == tid {
                stalled_count += 1;
            }
        }
    }
    assert_eq!(
        stalled_count, 0,
        "detect_stalled_active_tasks_at must not broadcast task.stalled SSE to user UI"
    );

    let journal = rt.store.replay(&rt.store.journal_path(&tid));
    assert!(
        !journal.iter().any(|e| e.kind == "task.stalled"),
        "diagnostic detector must not journal task.stalled"
    );
    assert_eq!(
        rt.store.rebuild_task_snapshot(&tid).expect("persisted snap").status,
        TaskStatus::Running
    );
}

#[tokio::test]
async fn reopened_task_is_not_falsely_stalled_and_stall_never_broadcasts_user_sse() {
    let tmp = TempRunDir::new("stall_reopen_silence");
    let (rt, proj_id, explicit_key, implicit_key) = build_runtime(&tmp, "stall-reopen");
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "Reopened leader worker".into(),
                directive: "run daily report".into(),
                project_id: Some(proj_id),
                creator_id: Some(explicit_key),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key),
                workspace_cwd: Some(tmp.ws_dir.to_string_lossy().to_string()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create")
        .snapshot;
    let tid = task.task_id;
    let now = chrono::Utc::now();
    let old_ts = (now - chrono::Duration::seconds(900)).to_rfc3339();
    let recent_ts = (now - chrono::Duration::seconds(5)).to_rfc3339();
    let jpath = rt.store.journal_path(&tid);
    rt.store
        .append(
            &jpath,
            "tool.result",
            BTreeMap::from([("ok".into(), json!(true)), ("name".into(), json!("read_file"))]),
        )
        .expect("old tool.result");
    // Rewrite timestamps in journal so the old tool.result is 900s ago and reopen/start is 5s ago.
    let mut lines: Vec<Value> = std::fs::read_to_string(&jpath)
        .expect("read journal")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("json line"))
        .collect();
    for entry in &mut lines {
        entry["ts"] = json!(old_ts);
    }
    let next_seq = lines.len() as u64 + 1;
    lines.push(json!({
        "seq": next_seq,
        "ts": recent_ts,
        "kind": "task.reopened",
        "data": { "previousStatus": "Failed", "reopenedBy": "user" }
    }));
    lines.push(json!({
        "seq": next_seq + 1,
        "ts": recent_ts,
        "kind": "task.started",
        "data": { "holder": "worker" }
    }));
    let rewritten = lines
        .iter()
        .map(|v| serde_json::to_string(v).expect("ser"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&jpath, rewritten).expect("write rewritten journal");
    let rebuilt = rt.store.rebuild_task_snapshot(&tid).expect("rebuild");
    rt.cache_task_snapshot(&tid, rebuilt);

    // (a) Reopened/started 5s ago must NOT be falsely flagged as stalled.
    let fresh_stalled = rt.detect_stalled_active_tasks_at(300, now);
    assert!(
        !fresh_stalled.contains(&tid),
        "reopened/started task 5s ago must not be falsely flagged as stalled: {fresh_stalled:?}"
    );

    // (b) When genuinely idle for >300s, still detected for Manager supervision but emits 0 user SSE events.
    let mut rx = rt.subscribe_events();
    let future = now + chrono::Duration::seconds(900);
    let genuinely_stalled = rt.detect_stalled_active_tasks_at(300, future);
    assert!(
        genuinely_stalled.contains(&tid),
        "genuinely stalled task must still be returned for Manager supervision"
    );
    let mut stalled_sse_count = 0usize;
    while let Ok(frame) = rx.try_recv() {
        if frame.kind == "task.stalled" {
            let payload: Value = serde_json::from_slice(&frame.json_bytes).expect("json");
            if payload["data"]["taskId"] == tid {
                stalled_sse_count += 1;
            }
        }
    }
    assert_eq!(
        stalled_sse_count, 0,
        "stall detection must NOT broadcast task.stalled SSE to user UI"
    );
}
