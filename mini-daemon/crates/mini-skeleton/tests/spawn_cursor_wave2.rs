//! Integration tests for Wave 2 & 3A of `rel-mini-0.2.30`:
//! - `swarm.spawn` verifier/worktree metadata & target worker back-linking
//! - non-blocking `DUPLICATE_OWNER_ADVISORY`, `SHARED_WORKTREE_CWD_ADVISORY`, `WORKTREE_CLEANUP_ADVISORY`
//! - `ledger.op(op="review.record")` receipt persistence on reviewer & target tasks
//! - `ledger.op(op="board.list")` `unreadOnly` / `since: "unread"` `lastSeenBoardSeq` cursor

use mini_config::{SseReplayOutcome, TaskStage, TaskStatus};
use mini_skeleton::{
    execute_tool_v2, MiniRuntime, MiniRuntimeConfig, ProviderMode, SpawnChildRequest,
    ToolExecContext, ToolRuntimeHooks,
};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-sc2-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).expect("create temp root");
        Self(dir)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup temp root {} failed: {err}", self.0.display());
            }
        }
    }
}

async fn boot_rt(root: &TempRoot) -> Arc<MiniRuntime> {
    MiniRuntime::boot(MiniRuntimeConfig {
        data_root: root.0.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump: false,
    })
    .await
    .expect("boot runtime")
}

fn tool_ctx(rt: &Arc<MiniRuntime>, task_id: &str, agent_key: &str, project_id: &str, ws: PathBuf) -> ToolExecContext {
    ToolExecContext {
        task_id: task_id.to_string(),
        agent_key: agent_key.to_string(),
        project_id: Some(project_id.to_string()),
        workspace_root: ws,
        data_root: rt.data_root().to_path_buf(),
        plugins: rt.plugins.clone(),
        exec_jobs: rt.exec_jobs.clone(),
        hooks: rt.clone(),
    }
}

#[tokio::test]
async fn swarm_spawn_verifier_backlinks_target_worker_and_persists_metadata() {
    let root = TempRoot::new("backlink");
    let rt = boot_rt(&root).await;

    let parent = rt
        .create_task("Leader".into(), "coordinate".into(), Some("proj-sc".into()), Some("proj-sc:explicit".into()))
        .expect("create leader");
    let ctx = tool_ctx(&rt, &parent.task_id, "proj-sc:explicit", "proj-sc", root.0.clone());

    let worker_res = execute_tool_v2(
        "swarm.spawn",
        &json!({
            "title": "Worker Patch",
            "directive": "Implement feature",
            "owner": "proj-sc:worker-a",
            "subagentRole": "worker",
            "assignedVerifier": "proj-sc:reviewer-a",
            "workspaceMode": "worktree",
            "workspaceCwd": root.0.join("wt-worker").display().to_string(),
        }),
        &ctx,
    )
    .await;
    assert!(worker_res.ok, "worker spawn failed: {:?}", worker_res.output);
    let worker_id = worker_res.output["task"]["taskId"].as_str().expect("worker taskId").to_string();
    assert_eq!(worker_res.output["task"]["assignedVerifier"], "proj-sc:reviewer-a");
    assert_eq!(worker_res.output["task"]["workspaceMode"], "worktree");
    assert!(worker_res.output.get("advisory").is_none());

    let verifier_res = execute_tool_v2(
        "swarm.spawn",
        &json!({
            "title": "Verify Worker Patch",
            "directive": "Review diff",
            "owner": "proj-sc:reviewer-a",
            "subagentRole": "reviewer",
            "verifyTargetTaskId": worker_id,
            "workspaceMode": "inherit",
        }),
        &ctx,
    )
    .await;
    assert!(verifier_res.ok, "verifier spawn failed: {:?}", verifier_res.output);
    let verifier_id = verifier_res.output["task"]["taskId"].as_str().expect("verifier taskId").to_string();
    assert_eq!(verifier_res.output["task"]["verifyTargetTaskId"], worker_id);
    assert_eq!(verifier_res.output["task"]["workspaceMode"], "inherit");

    let target_after = rt.store.snapshot().tasks.get(&worker_id).cloned().expect("target worker");
    assert_eq!(target_after.extra["assignedVerifier"], "proj-sc:reviewer-a");
    assert_eq!(target_after.extra["assignedVerifierTaskId"], verifier_id);

    let frames = match rt.sse.replay_since(0) {
        SseReplayOutcome::Replay { frames, .. } => frames,
        SseReplayOutcome::Gap(g) => panic!("unexpected gap: {g:?}"),
    };
    let worker_sse_updates = frames
        .iter()
        .filter(|f| {
            serde_json::from_slice::<Value>(&f.json_bytes)
                .ok()
                .is_some_and(|v| v["kind"] == "task.updated" && v["data"]["taskId"] == worker_id)
        })
        .count();
    assert!(
        worker_sse_updates >= 2,
        "expected initial spawn + back-link task.updated SSE for worker, got {worker_sse_updates}"
    );
}

#[tokio::test]
async fn swarm_spawn_emits_duplicate_owner_and_worktree_advisories_and_cleanup_advisory() {
    let root = TempRoot::new("advisories");
    let wt_dir = root.0.join("parent-wt");
    fs::create_dir_all(&wt_dir).expect("create parent wt");
    let rt = boot_rt(&root).await;

    let mut parent = rt
        .create_task("Leader".into(), "lead".into(), Some("proj-adv".into()), Some("proj-adv:explicit".into()))
        .expect("create leader");
    parent.extra.insert("workspaceCwd".to_string(), json!(wt_dir.display().to_string()));
    rt.store.update_task_in_memory(parent.clone());

    let first = rt
        .spawn_child_task_with_meta(SpawnChildRequest {
            parent_task_id: parent.task_id.clone(),
            title: "First Writer".into(),
            directive: "Write module A".into(),
            project_id: Some("proj-adv".into()),
            owner: Some("proj-adv:writer".into()),
            subagent_role: Some("worker".into()),
            task_kind: None,
            bug_ids: Vec::new(),
            workspace_cwd: Some(root.0.join("separate-wt").display().to_string()),
            session_id: None,
            verify_target_task_id: None,
            assigned_verifier: None,
            workspace_mode: Some("worktree".into()),
        })
        .expect("spawn first");
    assert!(first.get("advisory").is_none());

    let second = rt
        .spawn_child_task_with_meta(SpawnChildRequest {
            parent_task_id: parent.task_id.clone(),
            title: "Second Writer".into(),
            directive: "Write module B".into(),
            project_id: Some("proj-adv".into()),
            owner: Some("proj-adv:writer".into()),
            subagent_role: Some("worker".into()),
            task_kind: None,
            bug_ids: Vec::new(),
            workspace_cwd: Some(wt_dir.display().to_string()),
            session_id: None,
            verify_target_task_id: None,
            assigned_verifier: None,
            workspace_mode: Some("worktree".into()),
        })
        .expect("spawn second must be non-blocking");
    let advs = second["advisory"].as_array().expect("advisory array");
    let codes: Vec<&str> = advs.iter().filter_map(|a| a["code"].as_str()).collect();
    assert!(codes.contains(&"DUPLICATE_OWNER_ADVISORY"), "got {codes:?}");
    assert!(codes.contains(&"SHARED_WORKTREE_CWD_ADVISORY"), "got {codes:?}");
    assert!(advs.iter().all(|a| a["nonBlocking"] == true));

    let second_id = second["task"]["taskId"].as_str().expect("second id").to_string();
    for op in ["close", "stop", "archive"] {
        let mut t = rt.store.snapshot().tasks[&second_id].clone();
        t.status = TaskStatus::ReadyForReview;
        t.stage = TaskStage::ReadyForReview;
        t.extra.remove("lastLifecycleAdvisory");
        rt.store.update_task_in_memory(t);

        let op_res = rt.task_op(&second_id, op, &json!({})).expect("lifecycle op non-blocking");
        assert_eq!(op_res["advisory"]["code"], "WORKTREE_CLEANUP_ADVISORY", "op={op}");
        assert_eq!(op_res["advisory"]["nonBlocking"], true, "op={op}");
        let after = rt.store.snapshot().tasks[&second_id].clone();
        assert_eq!(after.extra["lastLifecycleAdvisory"]["code"], "WORKTREE_CLEANUP_ADVISORY");
        let journal = rt.store.read_journal(&second_id).expect("read journal");
        assert!(
            journal.records.iter().any(|r| {
                r.kind == "task.advisory"
                    && r.data.get("code").and_then(Value::as_str) == Some("WORKTREE_CLEANUP_ADVISORY")
            }),
            "expected task.advisory WORKTREE_CLEANUP_ADVISORY for op={op}"
        );
    }
}

#[tokio::test]
async fn ledger_review_record_persists_receipt_on_reviewer_and_target() {
    let root = TempRoot::new("review-rec");
    let rt = boot_rt(&root).await;

    let worker = rt
        .create_task("Worker".into(), "implement".into(), Some("proj-rev".into()), Some("proj-rev:worker".into()))
        .expect("create worker");
    let reviewer = rt
        .create_task_with_parent(
            "Reviewer".into(),
            "verify".into(),
            Some("proj-rev".into()),
            Some("proj-rev:reviewer".into()),
            Some(worker.task_id.clone()),
        )
        .expect("create reviewer");

    let res = rt
        .ledger_op(
            "review.record",
            &json!({
                "fromTaskId": reviewer.task_id,
                "reviewedTaskId": worker.task_id,
                "verdict": "changes_requested",
                "summary": "Missing edge test",
                "reportPath": "docs/reviews/r1.md",
                "callerAgentKey": "proj-rev:reviewer",
            }),
        )
        .expect("review.record rework");
    assert_eq!(res["ok"], true);
    assert_eq!(res["receipt"]["verdict"], "rework");
    assert_eq!(res["receipt"]["reportPath"], "docs/reviews/r1.md");

    let res_pass = rt
        .ledger_op(
            "review.record",
            &json!({
                "reviewerTaskId": reviewer.task_id,
                "reviewedTaskId": worker.task_id,
                "verdict": "lgtm",
                "summary": "All good",
                "author": "proj-rev:reviewer",
            }),
        )
        .expect("review.record pass");
    assert_eq!(res_pass["receipt"]["verdict"], "pass");

    for tid in [&reviewer.task_id, &worker.task_id] {
        let task = rt.store.snapshot().tasks.get(tid).cloned().expect("task in store");
        assert_eq!(task.review_receipts.len(), 2, "task {tid} receipts");
        assert_eq!(task.review_receipts[0].verdict, "rework");
        assert_eq!(task.review_receipts[1].verdict, "pass");
        let journal = rt.store.read_journal(tid).expect("read journal");
        let receipt_entries = journal.records.iter().filter(|r| r.kind == "review.receipt").count();
        assert_eq!(receipt_entries, 2, "task {tid} review.receipt journal entries");
    }

    let err = rt
        .ledger_op(
            "review.record",
            &json!({
                "fromTaskId": reviewer.task_id,
                "verdict": "maybe_later",
            }),
        )
        .expect_err("invalid verdict must fail");
    assert!(err.contains("unknown review verdict"), "{err}");
}

#[tokio::test]
async fn board_list_unread_only_advances_last_seen_board_seq_cursor() {
    let root = TempRoot::new("board-cursor");
    let rt = boot_rt(&root).await;

    let reader = rt
        .create_task("Reader".into(), "monitor".into(), Some("proj-cur".into()), Some("proj-cur:explicit".into()))
        .expect("create reader");

    rt.ledger_op(
        "board.post",
        &json!({
            "projectId": "proj-cur",
            "scope": "project",
            "author": "proj-cur:worker",
            "body": "first message",
        }),
    )
    .expect("post 1");
    rt.ledger_op(
        "board.post",
        &json!({
            "projectId": "proj-cur",
            "scope": "project",
            "author": "proj-cur:worker",
            "body": "second message",
        }),
    )
    .expect("post 2");

    let first_read = rt
        .ledger_op(
            "board.list",
            &json!({
                "projectId": "proj-cur",
                "fromTaskId": reader.task_id,
                "unreadOnly": true,
            }),
        )
        .expect("first unread read");
    let first_msgs = first_read["messages"].as_array().expect("messages");
    assert_eq!(first_msgs.len(), 2);
    let head1 = first_read["head"].as_u64().expect("head1");
    assert_eq!(
        rt.store.snapshot().tasks[&reader.task_id].extra["lastSeenBoardSeq"],
        json!(head1)
    );

    let empty_read = rt
        .ledger_op(
            "board.list",
            &json!({
                "projectId": "proj-cur",
                "fromTaskId": reader.task_id,
                "since": "unread",
            }),
        )
        .expect("second unread read");
    assert!(empty_read["messages"].as_array().expect("messages").is_empty());

    rt.ledger_op(
        "board.post",
        &json!({
            "projectId": "proj-cur",
            "scope": "project",
            "author": "proj-cur:worker",
            "body": "third message",
        }),
    )
    .expect("post 3");

    let third_read = rt
        .ledger_op(
            "board.list",
            &json!({
                "projectId": "proj-cur",
                "fromTaskId": reader.task_id,
                "since": "unread",
            }),
        )
    .expect("third unread read");
    let third_msgs = third_read["messages"].as_array().expect("messages");
    assert_eq!(third_msgs.len(), 1);
    assert_eq!(third_msgs[0]["body"], "third message");
    let head2 = third_read["head"].as_u64().expect("head2");
    assert!(head2 > head1);
    assert_eq!(
        rt.store.snapshot().tasks[&reader.task_id].extra["lastSeenBoardSeq"],
        json!(head2)
    );
}
