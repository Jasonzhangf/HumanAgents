//! Wave 1 & 2 P0 compliance + durability regression tests (`w12-skeleton-eng`):
//! 1. Illegal FSM transitions rejected Fail-Closed (no stage change, no WAL entry, no dispatch).
//! 2. Unnormalized subagent roles (`reviewer-1`, `verifier`, unknown role) fail closed (`TOOL_MASK_DENIED`),
//!    `PERMISSION_MATRIX` denies forbidden actions, and explicit `agentAllowedPaths` is enforced.
//! 3. `intakePaused: true` rejects new `handle_ui_chat_submit` intake with 409 `INTAKE_PAUSED`
//!    while still allowing replies to existing waiting tasks.
//! 4. Pre-existing `"in_flight"` `tool-idempotency.jsonl` record blocks duplicate execution;
//!    mutating tools write `"in_flight"` before side effects; `format_journal_delta_lines`
//!    surfaces dangling `tool.call` entries as `interrupted_in_flight`.
//! 5. Hot boot (`lazy_background = true`) does NOT set `full_hydration_complete` early and does
//!    NOT prune cold-paused tasks in `inference-pause.json` before cold hydration completes.
//! 6. Repeated crash recovery of a `Running` task persists `crash_count` across reboots and
//!    triggers `QuarantinePoisonPill` at the configured threshold.

use axum::http::StatusCode;
use mini_config::{JournalEntry, PendingAsk, TaskStage, TaskStatus, ToolIdempotencyRecord};
use mini_skeleton::context_assembly::format_journal_delta_lines;
use mini_skeleton::g15_tables::normalize_runtime_role;
use mini_skeleton::http::handlers_core::task_steer;
use mini_skeleton::http::handlers_parity::handle_ui_chat_submit;
use mini_skeleton::pause_control::InferencePauseState;
use mini_skeleton::projection::fold_legacy_journal_entry;
use mini_skeleton::run_multi_turn_agent;
use mini_skeleton::turn_loop::MultiTurnRequest;
use mini_skeleton::{
    execute_tool_v2, MiniRuntime, MiniRuntimeConfig, ProviderMode, ToolExecContext,
    ToolRuntimeHooks,
};
use mini_store::JsonlStore;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "w12-p0-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).expect("create temp root");
        Self(dir)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.0) {
            eprintln!("temp cleanup warning {}: {err}", self.0.display());
        }
    }
}

fn cfg_for(root: &PathBuf) -> MiniRuntimeConfig {
    MiniRuntimeConfig {
        data_root: root.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump: false,
    }
}

async fn boot_rt(root: &TempRoot) -> Arc<MiniRuntime> {
    MiniRuntime::boot(cfg_for(&root.0)).await.expect("boot rt")
}

#[tokio::test]
async fn illegal_fsm_transition_rejected_fail_closed_no_wal_no_stage_change() {
    let root = TempRoot::new("fsm-fail-closed");
    let rt = boot_rt(&root).await;

    let task = rt
        .create_task(
            "Fail Closed".into(),
            "do work".into(),
            Some("p1".into()),
            Some("p1:worker".into()),
        )
        .expect("create task");
    assert_eq!(task.status, TaskStatus::Queued);
    assert_eq!(task.stage, TaskStage::Dispatching);

    // Creation path must emit both task.created and task.queued via Created -> Enqueue -> Queued.
    let created_journal = rt.store.read_journal(&task.task_id).expect("journal");
    assert!(created_journal.records.iter().any(|e| e.kind == "task.created"));
    assert!(created_journal.records.iter().any(|e| e.kind == "task.queued"));
    let initial_len = created_journal.records.len();

    // Illegal jump: Queued -> Complete is NOT in TASK_TRANSITIONS.
    let err = ToolRuntimeHooks::task_op(&*rt, &task.task_id, "complete", &json!({}))
        .expect_err("Queued -> Complete must fail closed");
    assert!(err.contains("FSM_TRANSITION_REJECTED"), "unexpected err: {err}");

    let after = rt
        .store
        .snapshot()
        .tasks
        .get(&task.task_id)
        .cloned()
        .expect("task present");
    assert_eq!(after.status, TaskStatus::Queued);
    assert_eq!(after.stage, TaskStage::Dispatching);
    assert_eq!(after.owner_epoch, task.owner_epoch);
    let journal_after = rt.store.read_journal(&task.task_id).expect("journal after");
    assert_eq!(journal_after.records.len(), initial_len);
    assert!(!journal_after.records.iter().any(|e| e.kind == "task.closed"));

    // Illegal steer stop on Succeeded task returns 409 Conflict without epoch bump or WAL write.
    let succeeded = rt
        .store
        .cas_update_task(&task.task_id, task.owner_epoch, |t| {
            t.status = TaskStatus::Succeeded;
            t.stage = TaskStage::Closed;
        })
        .expect("seed succeeded");
    let (status, axum::Json(body)) = task_steer(
        axum::extract::State(Arc::clone(&rt)),
        axum::extract::Path(task.task_id.clone()),
        axum::Json(json!({ "action": "stop", "message": "too late" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["ok"], false);
    assert!(body["error"]
        .as_str()
        .unwrap_or("")
        .contains("FSM_TRANSITION_REJECTED"));
    let still_succeeded = rt
        .store
        .snapshot()
        .tasks
        .get(&task.task_id)
        .cloned()
        .expect("task still present");
    assert_eq!(still_succeeded.status, TaskStatus::Succeeded);
    assert_eq!(still_succeeded.owner_epoch, succeeded.owner_epoch);
    let journal_final = rt.store.read_journal(&task.task_id).expect("journal final");
    assert_eq!(journal_final.records.len(), initial_len);
}

#[tokio::test]
async fn unnormalized_roles_fail_closed_and_agent_allowed_paths_enforced() {
    assert_eq!(normalize_runtime_role("reviewer-1"), "reviewer");
    assert_eq!(normalize_runtime_role("verifier"), "reviewer");
    assert_eq!(normalize_runtime_role("verifier-2"), "reviewer");
    assert_eq!(normalize_runtime_role("worker-3"), "worker");
    assert_eq!(normalize_runtime_role("w1"), "worker");
    assert_eq!(normalize_runtime_role("planner"), "worker");
    assert_eq!(normalize_runtime_role("techmaster"), "tech_master");
    assert_eq!(normalize_runtime_role("mystery-unknown-role"), "reviewer");

    let root = TempRoot::new("role-mask");
    let rt = boot_rt(&root).await;
    let ws = root.0.join("ws");
    fs::create_dir_all(&ws).expect("mkdir ws");

    for raw_role in ["reviewer-1", "verifier", "mystery-unknown-role"] {
        let forbidden_file = ws.join(format!("should-not-exist-{raw_role}.txt"));
        let task = rt
            .create_task(
                format!("Role {raw_role}"),
                "try write".into(),
                Some("p1".into()),
                Some(format!("p1:{raw_role}")),
            )
            .expect("create task");
        let outcome = run_multi_turn_agent(
            Arc::clone(&rt),
            MultiTurnRequest {
                task_id: task.task_id.clone(),
                agent_key: format!("p1:{raw_role}"),
                session_id: "main".into(),
                role: raw_role.into(),
                project_id: Some("p1".into()),
                message: "attempt forbidden write".into(),
                workspace_root: Some(ws.clone()),
                max_steps: 2,
                delay_ms: None,
                estimated_context_tokens: None,
                context_window_tokens: Some(128_000),
                scripted_steps: vec![
                    json!({
                        "toolCalls": [
                            {
                                "id": format!("tc-write-{raw_role}"),
                                "name": "write_file",
                                "arguments": { "path": forbidden_file.display().to_string(), "content": "nope" }
                            },
                            {
                                "id": format!("tc-edit-{raw_role}"),
                                "name": "edit_file",
                                "arguments": { "path": forbidden_file.display().to_string(), "target": "a", "replacement": "b" }
                            }
                        ]
                    }),
                    json!({ "text": "done" }),
                ],
                record_user_chat: false,
            },
        )
        .await
        .expect("run multi turn");
        assert!(outcome.ok);
        assert!(
            !forbidden_file.exists(),
            "role `{raw_role}` must not write file"
        );
        let ctx_val = rt
            .live_turn_contexts
            .lock()
            .expect("live ctx")
            .get(&task.task_id)
            .cloned()
            .expect("saved live ctx");
        let denied_count = ctx_val
            .messages
            .iter()
            .filter(|m| m.content.contains("TOOL_MASK_DENIED"))
            .count();
        assert_eq!(denied_count, 2, "role `{raw_role}` expected 2 TOOL_MASK_DENIED");
    }

    // Memory role must be denied exec_command (`PERMISSION_MATRIX` + `TOOLS_MEMORY`).
    let mem_task = rt
        .create_task("Mem".into(), "exec".into(), Some("global".into()), Some("global:memory".into()))
        .expect("create mem task");
    let mem_out = run_multi_turn_agent(
        Arc::clone(&rt),
        MultiTurnRequest {
            task_id: mem_task.task_id.clone(),
            agent_key: "global:memory".into(),
            session_id: "main".into(),
            role: "memory".into(),
            project_id: Some("global".into()),
            message: "attempt exec".into(),
            workspace_root: Some(ws.clone()),
            max_steps: 2,
            delay_ms: None,
            estimated_context_tokens: None,
            context_window_tokens: Some(128_000),
            scripted_steps: vec![
                json!({
                    "toolCalls": [{
                        "id": "tc-mem-exec",
                        "name": "exec_command",
                        "arguments": { "command": "echo forbidden" }
                    }]
                }),
                json!({ "text": "done" }),
            ],
            record_user_chat: false,
        },
    )
    .await
    .expect("mem turn");
    assert!(mem_out.ok);
    let mem_ctx = rt
        .live_turn_contexts
        .lock()
        .expect("live ctx")
        .get(&mem_task.task_id)
        .cloned()
        .expect("mem live ctx");
    assert!(mem_ctx
        .messages
        .iter()
        .any(|m| m.content.contains("TOOL_MASK_DENIED")));

    // Explicit non-empty agentAllowedPaths denies writes outside [workspace_root, ...allowed_paths].
    let allowed_dir = root.0.join("allowed-extra");
    let outside_dir = root.0.join("outside-denied");
    fs::create_dir_all(&allowed_dir).expect("mkdir allowed");
    fs::create_dir_all(&outside_dir).expect("mkdir outside");
    let settings = json!({
        "agentAllowedPaths": {
            "p1:worker": [allowed_dir.display().to_string()]
        }
    });
    fs::write(
        root.0.join("runtime-settings.json"),
        serde_json::to_vec(&settings).expect("encode settings"),
    )
    .expect("write settings");
    let ctx = ToolExecContext {
        task_id: mem_task.task_id,
        agent_key: "p1:worker".into(),
        project_id: Some("p1".into()),
        workspace_root: ws.clone(),
        data_root: root.0.clone(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::new(Mutex::new(BTreeMap::new())),
        hooks: Arc::clone(&rt) as Arc<dyn ToolRuntimeHooks>,
    };
    let ok_res = execute_tool_v2(
        "write_file",
        &json!({ "path": allowed_dir.join("ok.txt").display().to_string(), "content": "ok" }),
        &ctx,
    )
    .await;
    assert!(ok_res.ok, "write inside allowed_dir must succeed: {:?}", ok_res.output);
    let denied_path = outside_dir.join("blocked.txt");
    let deny_res = execute_tool_v2(
        "write_file",
        &json!({ "path": denied_path.display().to_string(), "content": "blocked" }),
        &ctx,
    )
    .await;
    assert!(!deny_res.ok);
    assert_eq!(deny_res.output["error"], "AGENT_ALLOWED_PATHS_DENIED");
    assert!(!denied_path.exists());
}

#[tokio::test]
async fn intake_paused_rejects_new_chat_submit_and_allows_waiting_reply() {
    let root = TempRoot::new("intake-paused");
    let rt = boot_rt(&root).await;

    fs::write(
        root.0.join("runtime-settings.json"),
        serde_json::to_vec(&json!({ "intakePaused": true })).expect("encode settings"),
    )
    .expect("write runtime-settings");

    let (st_new, axum::Json(res_new)) = handle_ui_chat_submit(
        &rt,
        &json!({
            "agentKey": "proj-p:explicit",
            "sessionId": "main",
            "input": "start something new"
        }),
    );
    assert_eq!(st_new, StatusCode::CONFLICT);
    assert_eq!(res_new["ok"], false);
    assert_eq!(res_new["error"], "INTAKE_PAUSED");
    assert!(rt.store.snapshot().tasks.is_empty());

    // Existing waiting task reply must still succeed while intakePaused is true.
    let mut waiting = rt
        .create_task(
            "Await Human".into(),
            "need answer".into(),
            Some("proj-p".into()),
            Some("proj-p:explicit".into()),
        )
        .expect("create waiting task");
    waiting = rt
        .store
        .cas_update_task(&waiting.task_id, waiting.owner_epoch, |t| {
            t.status = TaskStatus::Waiting;
            t.stage = TaskStage::WaitingUser;
            t.pending_ask = Some(PendingAsk {
                question: "continue?".into(),
                options: Vec::new(),
                asked_by: None,
                multi_select: false,
                extra: BTreeMap::new(),
            });
            t.extra.insert("sessionId".into(), json!("main"));
            t.extra.insert("agentKey".into(), json!("proj-p:explicit"));
        })
        .expect("mark waiting");

    let (st_reply, axum::Json(res_reply)) = handle_ui_chat_submit(
        &rt,
        &json!({
            "agentKey": "proj-p:explicit",
            "sessionId": "main",
            "taskId": waiting.task_id,
            "input": "yes proceed"
        }),
    );
    assert_eq!(st_reply, StatusCode::OK);
    assert_eq!(res_reply["ok"], true);
    assert_eq!(res_reply["resumed"], true);
    assert_eq!(
        rt.store.snapshot().tasks[&waiting.task_id].status,
        TaskStatus::Queued
    );
}

#[tokio::test]
async fn preflight_in_flight_idempotency_blocks_duplicate_and_delta_surfaces_dangling_call() {
    let root = TempRoot::new("in-flight-idemp");
    let rt = boot_rt(&root).await;
    let ws = root.0.join("ws");
    fs::create_dir_all(&ws).expect("mkdir ws");

    let task = rt
        .create_task("Idemp".into(), "write".into(), Some("p1".into()), Some("p1:worker".into()))
        .expect("create task");
    rt.store
        .record_tool_idempotency(&ToolIdempotencyRecord {
            tool_call_id: "call-inflight-1".into(),
            task_id: task.task_id.clone(),
            tool_name: "write_file".into(),
            status: "in_flight".into(),
            outcome: Some(json!("in_flight")),
            created_at: "2027-01-02T00:00:00Z".into(),
            updated_at: "2027-01-02T00:00:00Z".into(),
            extra: BTreeMap::new(),
        })
        .expect("seed in_flight record");

    let dup_target = ws.join("dup.txt");
    let fresh_target = ws.join("fresh.txt");
    let outcome = run_multi_turn_agent(
        Arc::clone(&rt),
        MultiTurnRequest {
            task_id: task.task_id.clone(),
            agent_key: "p1:worker".into(),
            session_id: "main".into(),
            role: "worker".into(),
            project_id: Some("p1".into()),
            message: "run calls".into(),
            workspace_root: Some(ws.clone()),
            max_steps: 2,
            delay_ms: None,
            estimated_context_tokens: None,
            context_window_tokens: Some(128_000),
            scripted_steps: vec![
                json!({
                    "toolCalls": [
                        {
                            "id": "call-inflight-1",
                            "name": "write_file",
                            "arguments": { "path": dup_target.display().to_string(), "content": "dup" }
                        },
                        {
                            "id": "call-fresh-1",
                            "name": "write_file",
                            "arguments": { "path": fresh_target.display().to_string(), "content": "fresh" }
                        }
                    ]
                }),
                json!({ "text": "done" }),
            ],
            record_user_chat: false,
        },
    )
    .await
    .expect("run multi turn");
    assert!(outcome.ok);
    assert!(!dup_target.exists(), "in_flight call must not re-execute");
    assert!(fresh_target.exists(), "fresh call must execute");

    let live_ctx = rt
        .live_turn_contexts
        .lock()
        .expect("live ctx")
        .get(&task.task_id)
        .cloned()
        .expect("saved ctx");
    let dup_msg = live_ctx
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-inflight-1"))
        .expect("dup tool msg");
    let dup_json: Value = serde_json::from_str(&dup_msg.content).expect("json tool msg");
    assert_eq!(dup_json["ok"], false);
    assert_eq!(dup_json["deduplicated"], true);
    assert_eq!(dup_json["previousOutcome"], "in_flight");
    assert!(dup_json["advisory"]
        .as_str()
        .unwrap_or("")
        .contains("verify external state before retrying"));

    // Verify raw WAL wrote "in_flight" BEFORE "succeeded" for call-fresh-1.
    let raw_idemp = fs::read_to_string(rt.store.tool_idempotency_path()).expect("read idemp");
    let fresh_statuses: Vec<String> = raw_idemp
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["toolCallId"] == "call-fresh-1")
        .filter_map(|v| v["status"].as_str().map(ToOwned::to_owned))
        .collect();
    assert_eq!(fresh_statuses, vec!["in_flight", "succeeded"]);

    // Dangling tool.call surfaced by format_journal_delta_lines; completed call is not flagged.
    let entries = vec![
        JournalEntry {
            seq: 1,
            ts: "2027-01-02T00:00:00Z".into(),
            kind: "tool.call".into(),
            data: BTreeMap::from([
                ("callId".into(), json!("call-dangling")),
                ("name".into(), json!("write_file")),
            ]),
            extra: BTreeMap::new(),
        },
        JournalEntry {
            seq: 2,
            ts: "2027-01-02T00:00:01Z".into(),
            kind: "tool.call".into(),
            data: BTreeMap::from([
                ("callId".into(), json!("call-done")),
                ("name".into(), json!("read_file")),
            ]),
            extra: BTreeMap::new(),
        },
        JournalEntry {
            seq: 3,
            ts: "2027-01-02T00:00:02Z".into(),
            kind: "tool.result".into(),
            data: BTreeMap::from([
                ("callId".into(), json!("call-done")),
                ("name".into(), json!("read_file")),
                ("ok".into(), json!(true)),
                ("output".into(), json!("ok")),
            ]),
            extra: BTreeMap::new(),
        },
    ];
    let lines = format_journal_delta_lines(&entries);
    assert!(
        lines.iter().any(|l| l.contains(
            "[tool:write_file status=interrupted_in_flight callId=call-dangling] verify prior side effects before repeating"
        )),
        "expected interrupted_in_flight line, got {lines:?}"
    );
    assert!(!lines.iter().any(|l| l.contains("call-done") && l.contains("interrupted_in_flight")));
}

#[tokio::test]
async fn hot_boot_does_not_prune_cold_paused_task_before_full_hydration() {
    let root = TempRoot::new("hot-boot-pause");
    let store = JsonlStore::new(root.0.clone());

    // Seed 1 older cold task (outside HOT_TASK_LIMIT=100) paused in inference-pause.json.
    let cold_id = "task-cold-paused-001";
    store
        .append_journal_entry(
            cold_id,
            "task.created",
            BTreeMap::from([
                ("title".into(), json!("Cold Paused")),
                ("directive".into(), json!("stay frozen")),
                ("projectId".into(), json!("p-cold")),
                ("currentOwner".into(), json!("p-cold:explicit")),
                ("status".into(), json!("stopped")),
                ("stage".into(), json!("dispatching")),
            ]),
        )
        .expect("seed cold created");
    store
        .append_journal_entry(
            cold_id,
            "task.stopped",
            BTreeMap::from([
                ("paused".into(), json!(true)),
                ("stage".into(), json!("dispatching")),
            ]),
        )
        .expect("seed cold stopped");

    let mut pause = InferencePauseState::default();
    pause
        .paused_agents
        .insert("p-cold:explicit".into(), vec![cold_id.into()]);
    store
        .save_inference_pause(&pause.to_value())
        .expect("save inference-pause.json");

    // Seed 105 newer terminal tasks so cold_id is excluded from hot snapshot.
    for i in 0..105 {
        let tid = format!("task-hot-{i:03}");
        store
            .append_journal_entry(
                &tid,
                "task.created",
                BTreeMap::from([
                    ("title".into(), json!(format!("Hot {i}"))),
                    ("directive".into(), json!("done")),
                    ("projectId".into(), json!("p-hot")),
                    ("currentOwner".into(), json!("p-hot:worker")),
                ]),
            )
            .expect("seed hot created");
        store
            .append_journal_entry(
                &tid,
                "task.closed",
                BTreeMap::from([("outcome".into(), json!("succeeded"))]),
            )
            .expect("seed hot closed");
    }

    let rt = MiniRuntime::boot_deferred(cfg_for(&root.0)).expect("boot_deferred");
    rt.complete_deferred_boot(true).await.expect("hot boot");

    // Wait for cold hydration to finish; verify cold paused task was preserved, never pruned!
    let mut hydrated = false;
    for _ in 0..120 {
        if rt.full_hydration_complete.load(Ordering::SeqCst) {
            hydrated = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(hydrated, "background cold hydration must complete");
    let after_pause = InferencePauseState::load_from_store(&rt.store);
    assert!(
        after_pause
            .paused_agents
            .get("p-cold:explicit")
            .is_some_and(|ids| ids.iter().any(|id| id == cold_id)),
        "cold paused task must NOT be pruned during hot boot: {after_pause:?}"
    );
    assert!(rt.store.snapshot().tasks.contains_key(cold_id));
}

#[tokio::test]
async fn repeated_crash_recovery_persists_crash_count_and_quarantines_at_threshold() {
    let root = TempRoot::new("crash-count");
    let store = JsonlStore::new(root.0.clone());
    let tid = "task-crash-loop-001";

    store
        .append_journal_entry(
            tid,
            "task.created",
            BTreeMap::from([
                ("title".into(), json!("Crash Loop")),
                ("directive".into(), json!("crash repeatedly")),
                ("projectId".into(), json!("p1")),
                ("currentOwner".into(), json!("p1:worker")),
            ]),
        )
        .expect("seed created");
    store
        .append_journal_entry(tid, "task.queued", BTreeMap::new())
        .expect("seed queued");

    // Simulate 3 consecutive crashes while Running (default poison_pill_crash_threshold = 3).
    for expected_crash in 1..=2 {
        store
            .append_journal_entry(tid, "task.started", BTreeMap::new())
            .expect("seed started");
        let rt = boot_rt(&root).await;
        let snap = rt.store.snapshot();
        let t = snap.tasks.get(tid).expect("task exists");
        assert_eq!(t.crash_count, expected_crash);
        assert!(!t.quarantined);
        assert_eq!(t.status, TaskStatus::Queued);
        assert!(rt.boot_report_snapshot().quarantined_tasks.is_empty());
        rt.shutdown().await;
    }

    // 3rd crash triggers QuarantinePoisonPill and persists crashCount=3 + quarantined=true.
    store
        .append_journal_entry(tid, "task.started", BTreeMap::new())
        .expect("seed started #3");
    let rt3 = boot_rt(&root).await;
    assert_eq!(
        rt3.boot_report_snapshot().quarantined_tasks,
        vec![tid.to_string()]
    );
    let snap3 = rt3.store.snapshot();
    let t3 = snap3.tasks.get(tid).expect("task #3");
    assert_eq!(t3.crash_count, 3);
    assert!(t3.quarantined);
    assert_eq!(t3.status, TaskStatus::Blocked);
    rt3.shutdown().await;

    // 4th pure disk fold confirms durability across reboots.
    let snap4 = store
        .build_snapshot_from_disk(fold_legacy_journal_entry)
        .expect("fold #4");
    let t4 = snap4.tasks.get(tid).expect("task #4");
    assert_eq!(t4.crash_count, 3);
    assert!(t4.quarantined);
    assert_eq!(t4.status, TaskStatus::Blocked);
}
