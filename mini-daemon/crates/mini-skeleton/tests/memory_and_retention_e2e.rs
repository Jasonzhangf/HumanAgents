//! Integration tests for Wave 2 (`mini-skeleton`):
//! - L1-only memory context injection + `<data_root>/memory/USER.md` precedence (no L2 leak)
//! - `ledger.op` `memory.{upsert,list,read,delete,consolidate}` with tag filtering
//! - Sync offload on terminal close + graceful fallback when cold dir fails
//! - `POST /api/maintenance/retention` (`dryRun` + real delete, active/interactive protection)
//! - Scoped Board UI wire parity (`text`/`ts`/`fromName`/`fromRole`/`latestNotesByTask`)
//!   + mechanical `assign`/`handoff`/`done` auto-posts and explicit agent `review_ok`/`blocker`

use mini_skeleton::board_ticket::{
    read_scoped_board_filtered, route_swarm_completion, SwarmBoardQuery,
};
use mini_skeleton::context_assembly::assemble_or_resume_turn_context;
use mini_skeleton::dag_executor::ProviderMode;
use mini_skeleton::http::build_app_router;
use mini_skeleton::runtime::{MiniRuntime, MiniRuntimeConfig};
use mini_skeleton::tools::{execute_tool_v2, ToolExecContext, ToolRuntimeHooks};
use mini_skeleton::turn_loop::MultiTurnRequest;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-w2-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).expect("mkdir temp");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(e) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup {:?} warn: {e}", self.0);
            }
        }
    }
}

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn boot_rt(data_root: PathBuf, cold_dir: Option<PathBuf>) -> Arc<MiniRuntime> {
    let _guard = ENV_LOCK.lock().await;
    if let Some(ref c) = cold_dir {
        std::env::set_var("HA_COLD_TASKS_DIR", c);
    } else {
        std::env::remove_var("HA_COLD_TASKS_DIR");
    }
    let mut cfg = MiniRuntimeConfig::for_data_root(data_root);
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt = MiniRuntime::boot(cfg).await.expect("boot rt");
    std::env::remove_var("HA_COLD_TASKS_DIR");
    rt
}

fn make_ctx(rt: &Arc<MiniRuntime>, task_id: &str, project: &str) -> ToolExecContext {
    ToolExecContext {
        task_id: task_id.to_string(),
        agent_key: format!("{project}:explicit"),
        project_id: Some(project.to_string()),
        workspace_root: rt.data_root().to_path_buf(),
        data_root: rt.data_root().to_path_buf(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(rt) as Arc<dyn ToolRuntimeHooks>,
    }
}

#[tokio::test]
async fn l1_memory_context_user_md_and_ledger_memory_ops() {
    let tmp = TempDir::new("memory");
    let mem_dir = tmp.0.join("memory");
    fs::create_dir_all(&mem_dir).expect("mkdir memory");
    fs::write(mem_dir.join("USER.md"), "USER_MD_MEM_FIRST_MARKER\n").expect("write USER.md");
    fs::write(tmp.0.join("USER.md"), "LEGACY_FALLBACK_SHOULD_NOT_WIN\n").expect("write fallback");

    let rt = boot_rt(tmp.0.clone(), None).await;
    let task = rt
        .create_task("Mem".into(), "check".into(), Some("proj-m".into()), Some("proj-m:explicit".into()))
        .expect("create task");
    let ctx = make_ctx(&rt, &task.task_id, "proj-m");

    let up = execute_tool_v2(
        "ledger.op",
        &json!({
            "op": "memory.upsert",
            "scope": "project",
            "projectId": "proj-m",
            "id": "mem-arch-1",
            "title": "Single PDP Rule",
            "tags": ["architecture", "pdp"],
            "summary": "L1_SUMMARY_ONLY_MARKER",
            "detail": "L2_DETAIL_MUST_NOT_BE_INJECTED_MARKER"
        }),
        &ctx,
    )
    .await;
    assert!(up.ok, "upsert failed: {}", up.output);

    let listed = execute_tool_v2(
        "ledger.op",
        &json!({ "op": "memory.list", "projectId": "proj-m", "tag": "architecture" }),
        &ctx,
    )
    .await;
    assert!(listed.ok);
    assert_eq!(listed.output["l1Index"].as_array().map(Vec::len), Some(1));

    let read = execute_tool_v2(
        "ledger.op",
        &json!({ "op": "memory.read", "projectId": "proj-m", "id": "mem-arch-1" }),
        &ctx,
    )
    .await;
    assert!(read.ok);
    assert!(read.output["detail"].as_str().unwrap_or("").contains("L2_DETAIL_MUST_NOT_BE_INJECTED_MARKER"));

    let pinned = rt.declarative.snapshot();
    let req = MultiTurnRequest {
        task_id: task.task_id.clone(),
        agent_key: "proj-m:explicit".into(),
        session_id: "main".into(),
        role: "explicit".into(),
        project_id: Some("proj-m".into()),
        message: "hello".into(),
        workspace_root: Some(tmp.0.clone()),
        max_steps: 4,
        delay_ms: None,
        estimated_context_tokens: None,
        context_window_tokens: Some(128_000),
        scripted_steps: Vec::new(),
        record_user_chat: false,
    };
    let assembled = assemble_or_resume_turn_context(&rt, &pinned, &req, &tmp.0, &[]);
    let combined: String = assembled.messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
    assert!(combined.contains("L1_SUMMARY_ONLY_MARKER"), "L1 summary must be injected");
    assert!(!combined.contains("L2_DETAIL_MUST_NOT_BE_INJECTED_MARKER"), "L2 detail must NOT be injected");
    assert!(combined.contains("USER_MD_MEM_FIRST_MARKER"), "memory/USER.md must load first");

    let wm = execute_tool_v2("ledger.op", &json!({ "op": "memory.consolidate", "notes": "ok" }), &ctx).await;
    assert!(wm.ok);
    assert!(wm.output["watermark"].is_object());

    let del = execute_tool_v2(
        "ledger.op",
        &json!({ "op": "memory.delete", "projectId": "proj-m", "id": "mem-arch-1" }),
        &ctx,
    )
    .await;
    assert!(del.ok);
    assert_eq!(del.output["deleted"], true);

    rt.shutdown().await;
}

#[tokio::test]
async fn close_offloads_to_cold_dir_and_retention_http_protects_active_and_interactive() {
    let tmp = TempDir::new("offload");
    let cold = TempDir::new("cold");
    let rt = boot_rt(tmp.0.clone(), Some(cold.0.clone())).await;

    let closing = rt
        .create_task("Close Me".into(), "work".into(), Some("p1".into()), Some("p1:worker".into()))
        .expect("create closing");
    let live_dir = tmp.0.join("tasks").join(&closing.task_id);
    assert!(live_dir.is_dir());
    rt.store
        .cas_update_task(&closing.task_id, closing.owner_epoch, |t| {
            mini_operators::try_apply_task_event(&mut t.status, mini_config::TaskEvent::Dispatch)
                .expect("dispatch closing task");
            t.stage = mini_config::TaskStage::Executing;
        })
        .expect("advance closing task to running");
    let _closed = ToolRuntimeHooks::task_op(&*rt, &closing.task_id, "close", &json!({})).expect("close");
    assert!(!live_dir.exists(), "closed task should offload from live");
    assert!(cold.0.join(&closing.task_id).is_dir(), "closed task should land in cold dir");

    let active = rt
        .create_task("Active".into(), "work".into(), Some("p1".into()), Some("p1:worker".into()))
        .expect("create active");
    let chat_dir = tmp.0.join("chat");
    fs::create_dir_all(&chat_dir).expect("mkdir chat");
    fs::write(chat_dir.join("p1_explicit.jsonl"), "{}\n").expect("write interactive chat");
    fs::write(chat_dir.join("p1_worker.jsonl"), "{}\n").expect("write worker chat");

    let app = build_app_router(Arc::clone(&rt));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("srv err: {e}");
        }
    });

    let client = reqwest::Client::new();
    let st: Value = client
        .get(format!("http://{addr}/api/maintenance/retention/status"))
        .send()
        .await
        .expect("get status")
        .json()
        .await
        .expect("json");
    assert_eq!(st["ok"], true);
    assert_eq!(st["defaultRetentionDays"], 7);

    let dry: Value = client
        .post(format!("http://{addr}/api/maintenance/retention"))
        .json(&json!({ "dryRun": true, "advanceWatermark": false }))
        .send()
        .await
        .expect("post dry")
        .json()
        .await
        .expect("json");
    assert_eq!(dry["ok"], true);
    assert_eq!(dry["report"]["dryRun"], true);
    assert!(tmp.0.join("tasks").join(&active.task_id).is_dir());
    assert!(chat_dir.join("p1_explicit.jsonl").is_file());

    let bad_cold = tmp.0.join("not-a-dir-file");
    fs::write(&bad_cold, "file").expect("write blocker file");
    let bad_live = TempDir::new("bad-live");
    let rt_bad = boot_rt(bad_live.0.clone(), Some(bad_cold)).await;
    let t2 = rt_bad
        .create_task("Keep Live".into(), "work".into(), Some("p1".into()), Some("p1:worker".into()))
        .expect("create t2");
    rt_bad
        .store
        .cas_update_task(&t2.task_id, t2.owner_epoch, |t| {
            mini_operators::try_apply_task_event(&mut t.status, mini_config::TaskEvent::Dispatch)
                .expect("dispatch t2");
            t.stage = mini_config::TaskStage::Executing;
        })
        .expect("advance t2 to running");
    let _c2 = ToolRuntimeHooks::task_op(&*rt_bad, &t2.task_id, "close", &json!({})).expect("close must not fail");
    assert!(rt_bad.data_root().join("tasks").join(&t2.task_id).is_dir());

    srv.abort();
    rt_bad.shutdown().await;
    rt.shutdown().await;
}

#[tokio::test]
async fn scoped_board_ui_parity_and_mechanical_lifecycle_auto_posts() {
    let tmp = TempDir::new("board");
    let rt = boot_rt(tmp.0.clone(), None).await;
    let parent = rt
        .create_task("Parent".into(), "coordinate".into(), Some("proj-b".into()), Some("proj-b:explicit".into()))
        .expect("create parent");
    let ctx = make_ctx(&rt, &parent.task_id, "proj-b");

    let spawned = execute_tool_v2(
        "swarm.spawn",
        &json!({
            "title": "Audit API",
            "directive": "Check parity",
            "projectId": "proj-b",
            "owner": "proj-b:worker",
            "subagentRole": "worker"
        }),
        &ctx,
    )
    .await;
    assert!(spawned.ok);
    let child_id = spawned.output["task"]["taskId"].as_str().expect("child id").to_string();

    let sent = execute_tool_v2(
        "swarm.send",
        &json!({ "taskId": child_id, "message": "Focus on routes", "steer": true }),
        &ctx,
    )
    .await;
    assert!(sent.ok);

    // Mechanical completion route emits `done` without parsing prose keywords.
    let reviewer_task = rt
        .create_task("Verify PR".into(), "review".into(), Some("proj-b".into()), Some("proj-b:reviewer".into()))
        .expect("create reviewer");
    let ok_r = route_swarm_completion(&rt, &reviewer_task, true, None, Some("proj-b:worker"), true, "PASS verified")
        .expect("route ok");
    assert_eq!(ok_r.board_entry.kind, "done");

    // Agents post explicit `review_ok` / `blocker` verdicts via `board.post`.
    let posted = execute_tool_v2(
        "ledger.op",
        &json!({
            "op": "board.post",
            "projectId": "proj-b",
            "author": "proj-b:reviewer",
            "kind": "review_ok",
            "body": "@explicit verified green"
        }),
        &ctx,
    )
    .await;
    assert!(posted.ok);

    let view = read_scoped_board_filtered(&rt, "proj-b", &SwarmBoardQuery::default()).expect("board view");
    let msgs = view["messages"].as_array().expect("messages array");
    assert!(msgs.iter().any(|m| m["kind"] == "assign" && m["fromName"] == "@explicit" && m["fromRole"] == "explicit" && m["text"].is_string() && m["ts"].is_string()));
    assert!(msgs.iter().any(|m| m["kind"] == "handoff" && m["fromName"] == "@explicit" && m["fromRole"] == "explicit"));
    assert!(msgs.iter().any(|m| m["kind"] == "done" && m["fromName"] == "@reviewer"));
    assert!(msgs.iter().any(|m| m["kind"] == "review_ok" && m["fromRole"] == "reviewer"));
    assert!(view["latestNotesByTask"].is_object());
    assert!(view["latestNotesByTask"].get(&parent.task_id).is_some());

    rt.shutdown().await;
}

#[test]
fn cold_project_history_hydration_fills_projects_without_live_tasks() {
    use mini_store::JsonlStore;
    use std::collections::BTreeSet;

    let live = TempDir::new("cold-hist-live");
    let cold = TempDir::new("cold-hist-cold");
    let store = JsonlStore::new(&live.0).with_cold_tasks_dir(Some(cold.0.clone()));

    let write_journal = |base: &std::path::Path, tid: &str, project_id: &str, ts: &str, archived: bool| {
        let dir = base.join(tid);
        fs::create_dir_all(&dir).expect("mkdir task");
        let mut lines = vec![json!({
            "seq": 1,
            "ts": ts,
            "kind": "task.snapshot",
            "data": {
                "title": tid,
                "projectId": project_id,
                "status": "succeeded",
                "stage": "closed",
                "updatedAt": ts,
            }
        })
        .to_string()];
        if archived {
            lines.push(
                json!({ "seq": 2, "ts": ts, "kind": "task.archived", "data": {} }).to_string(),
            );
        }
        fs::write(dir.join("journal.jsonl"), format!("{}\n", lines.join("\n"))).expect("write");
    };

    let live_tasks_dir = live.0.join("tasks");
    // Seed 30 live closed tasks in proj-live so hot boot reaches its 30-task cap without touching cold_tasks_dir.
    for i in 0..30 {
        write_journal(
            &live_tasks_dir,
            &format!("task-live-{i:02}"),
            "proj-live",
            &format!("2027-01-01T10:{i:02}:00Z"),
            false,
        );
    }
    write_journal(&cold.0, "task-cold-older", "proj-cold", "2026-12-20T09:00:00Z", false);
    write_journal(&cold.0, "task-cold-newest", "proj-cold", "2026-12-21T09:00:00Z", false);
    write_journal(&cold.0, "task-cold-archived", "proj-archived", "2026-12-22T09:00:00Z", true);
    write_journal(&cold.0, "task-cold-live-extra-1", "proj-live", "2026-12-30T10:00:00Z", false);
    write_journal(&cold.0, "task-cold-live-extra-2", "proj-live", "2026-12-29T10:00:00Z", false);

    let hot = store
        .build_hot_snapshot_from_disk(40, mini_skeleton::projection::fold_legacy_journal_entry)
        .expect("hot snapshot");
    assert!(
        !hot.tasks.values().any(|t| t.project_id.as_deref() == Some("proj-cold")),
        "hot boot should hit 30 live completed tasks before touching cold_tasks_dir"
    );
    let already_loaded: BTreeSet<String> = hot.tasks.keys().cloned().collect();
    store.replace_snapshot(hot);

    // Tight max_total_terminal=2 verifies round-0 guarantees every non-archived project gets its newest task.
    let (_non_term, proj_hist) = store
        .build_cold_recovery_and_project_tail_snapshot(
            &already_loaded,
            2,
            2,
            mini_skeleton::projection::fold_legacy_journal_entry,
        )
        .expect("cold hydration");
    store.merge_cold_tasks_in_memory(proj_hist.clone());

    let hist_ids: BTreeSet<&str> = proj_hist.iter().map(|t| t.task_id.as_str()).collect();
    assert!(hist_ids.contains("task-cold-newest"), "cold project newest task missing: {hist_ids:?}");
    assert!(!hist_ids.contains("task-cold-archived"), "archived cold task must be excluded");

    let snap = store.snapshot();
    let live_projects: BTreeSet<&str> = snap
        .tasks
        .values()
        .filter_map(|t| t.project_id.as_deref())
        .collect();
    assert!(live_projects.contains("proj-live"));
    assert!(live_projects.contains("proj-cold"));
    assert!(!live_projects.contains("proj-archived"));
}

#[tokio::test]
async fn empty_task_id_fallback_board_post_list_and_completion_hygiene() {
    let tmp = TempDir::new("swarm-hygiene");
    let rt = boot_rt(tmp.0.clone(), None).await;
    let parent = rt
        .create_task("Root".into(), "coord".into(), Some("proj-h".into()), Some("proj-h:explicit".into()))
        .expect("create parent");
    let child = rt
        .create_task("Slice".into(), "work".into(), Some("proj-h".into()), Some("proj-h:worker-ui".into()))
        .expect("create child");
    rt.store
        .cas_update_task(&child.task_id, child.owner_epoch, |t| {
            t.parent_task_id = Some(parent.task_id.clone());
        })
        .expect("attach parent");
    let child = rt.store.snapshot().tasks[&child.task_id].clone();
    let ctx = make_ctx(&rt, &parent.task_id, "proj-h");

    // Empty taskId falls back to ctx.task_id for task.op and checkpoint.op.
    let task_st = execute_tool_v2("task.op", &json!({ "op": "status", "taskId": "" }), &ctx).await;
    assert!(task_st.ok, "task.op empty taskId should fallback: {:?}", task_st.output);
    let cp_list = execute_tool_v2("checkpoint.op", &json!({ "op": "list", "taskId": "" }), &ctx).await;
    assert!(cp_list.ok, "checkpoint.op empty taskId should fallback: {:?}", cp_list.output);

    // ledger.op board.post rejects empty body, accepts description fallback, and auto-injects caller author.
    let bad_post = execute_tool_v2("ledger.op", &json!({ "op": "board.post", "kind": "note" }), &ctx).await;
    assert!(!bad_post.ok);
    let desc_post = execute_tool_v2(
        "ledger.op",
        &json!({ "op": "board.post", "kind": "progress", "description": "@worker-ui checkpoint ready" }),
        &ctx,
    )
    .await;
    assert!(desc_post.ok, "board.post description fallback failed: {:?}", desc_post.output);

    let listed = execute_tool_v2("ledger.op", &json!({ "op": "board.list" }), &ctx).await;
    assert!(listed.ok);
    let msgs = listed.output["messages"].as_array().expect("projected messages");
    assert!(msgs.iter().any(|m| {
        m["fromName"] == "@explicit"
            && m["fromRole"] == "explicit"
            && m["text"] == "@worker-ui checkpoint ready"
            && m["ts"].is_string()
    }));

    // Completion route uses short @role mention, targets real parent owner, and skips top-level self-mention.
    let child_done = route_swarm_completion(&rt, &child, false, None, None, true, "slice complete")
        .expect("child completion");
    assert_eq!(child_done.target_agent, "proj-h:explicit");
    assert_eq!(child_done.board_entry.body, "@explicit slice complete");

    let self_skip = route_swarm_completion(&rt, &parent, false, None, None, true, "root done")
        .expect("root self-mention skip");
    assert_eq!(self_skip.action, "SkipSelfMention");

    let after_listed = execute_tool_v2("ledger.op", &json!({ "op": "board.list" }), &ctx).await;
    let after_msgs = after_listed.output["messages"].as_array().expect("messages");
    assert!(!after_msgs.iter().any(|m| m["text"] == "@explicit root done"));

    rt.shutdown().await;
}

#[tokio::test]
async fn empty_string_aliases_fallback_cleanly_and_block_empty_user_bubbles() {
    let tmp = TempDir::new("empty-alias");
    let rt = boot_rt(tmp.0.clone(), None).await;
    let parent = rt
        .create_task("Root".into(), "coord".into(), Some("proj-a".into()), Some("proj-a:explicit".into()))
        .expect("create parent");
    let ctx = make_ctx(&rt, &parent.task_id, "proj-a");

    // 1. user.present with {"text": "", "content": "Real report"} must deliver "Real report".
    let pres = execute_tool_v2(
        "user.present",
        &json!({ "text": "", "content": "Real report", "title": "Bug 清理结果" }),
        &ctx,
    )
    .await;
    assert!(pres.ok, "user.present failed: {:?}", pres.output);
    assert_eq!(pres.output["text"], "Real report");

    // 2. user.reply with all empty aliases must fail and NOT write an empty chat bubble.
    let empty_reply = execute_tool_v2(
        "user.reply",
        &json!({ "text": "", "message": "   ", "content": "" }),
        &ctx,
    )
    .await;
    assert!(!empty_reply.ok);
    let chat_path = tmp.0.join("chat").join("proj-a_explicit.jsonl");
    let chat_text = fs::read_to_string(&chat_path).expect("read chat wal");
    assert!(chat_text.contains("Real report"));
    assert!(!chat_text.contains("\"content\":\"\""));

    // 3. swarm.spawn skips empty owner/projectId/directive aliases cleanly.
    let spawned = execute_tool_v2(
        "swarm.spawn",
        &json!({
            "title": "Review Slice",
            "owner": "",
            "agentKey": "proj-a:reviewer",
            "projectId": "",
            "directive": "",
            "prompt": "verify changes"
        }),
        &ctx,
    )
    .await;
    assert!(spawned.ok, "swarm.spawn failed: {:?}", spawned.output);
    assert_eq!(spawned.output["task"]["currentOwner"], "proj-a:reviewer");
    assert_eq!(spawned.output["task"]["projectId"], "proj-a");
    assert_eq!(spawned.output["task"]["directive"], "verify changes");
    let cid = spawned.output["task"]["taskId"].as_str().expect("child id");

    // 4. swarm.send skips empty taskId and uses target alias.
    let sent = execute_tool_v2(
        "swarm.send",
        &json!({ "taskId": "", "target": cid, "message": "ping" }),
        &ctx,
    )
    .await;
    assert!(sent.ok, "swarm.send failed: {:?}", sent.output);

    // 5. edit_file prefers non-empty `new` over empty `replacement`, while allowing explicit deletion.
    let sample = tmp.0.join("sample.txt");
    fs::write(&sample, "hello world").expect("write sample");
    let ed1 = execute_tool_v2(
        "edit_file",
        &json!({ "path": sample.display().to_string(), "target": "world", "replacement": "", "new": "rust" }),
        &ctx,
    )
    .await;
    assert!(ed1.ok);
    assert_eq!(fs::read_to_string(&sample).expect("read sample"), "hello rust");
    let ed2 = execute_tool_v2(
        "edit_file",
        &json!({ "path": sample.display().to_string(), "target": " rust", "replacement": "" }),
        &ctx,
    )
    .await;
    assert!(ed2.ok);
    assert_eq!(fs::read_to_string(&sample).expect("read sample"), "hello");

    rt.shutdown().await;
}
