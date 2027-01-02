//! Wave 3 regression tests:
//! - Declarative dispatch guard policy table (`human_ui_only`, `human_confirmed`,
//!   `human_or_tech_master`, `rehearsal_receipt_passed`)
//! - Agent-invoked `task.op` / `swarm.stop` ownership and in-flight child guards
//! - Durable `sessionId`, `lastTurnEndReview`, `chat_queues`, and locked `agent-inbox.json`

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::Json;
use mini_config::{
    AgentInboxMessage, PluginKind, PluginRiskTier, TaskStage, TaskStatus,
};
use mini_operators::{
    op_route_adjudicate_chip, DispatchRouteRequest, DEFAULT_DISPATCH_ADJUDICATE_POLICY,
};
use mini_skeleton::http::handlers_parity::handle_ui_chat_submit;
use mini_skeleton::http::op_query::handle_op;
use mini_skeleton::scheduler::RunToYieldScheduler;
use mini_skeleton::swarm_closure::stash_turn_end_review;
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode, ToolRuntimeHooks};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-w3-{tag}-{}-{}",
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

#[test]
fn dispatch_guard_table_enforces_human_ui_confirm_and_tech_master() {
    let chip = op_route_adjudicate_chip();
    let run = |key, actor, channel, confirmed| {
        chip.run(
            &DEFAULT_DISPATCH_ADJUDICATE_POLICY,
            DispatchRouteRequest {
                key,
                actor,
                project_id: "proj-w3",
                channel,
                is_external: false,
                human_confirmed: confirmed,
            },
        )
    };

    assert!(run("upgrade.approve", "proj-w3:worker", "http", true).is_err());
    assert!(run("upgrade.approve", "human", "tool", true).is_err());
    assert!(run("upgrade.approve", "human", "http", false).is_ok());

    assert!(run("task.remove", "human", "http", false).is_err());
    assert!(run("task.remove", "human", "http", true).is_ok());
    assert!(run("project.delete", "human", "http", false).is_err());
    assert!(run("project.delete", "human", "http", true).is_ok());

    assert!(run("runtime.set_bedrock_tunables", "proj-w3:worker", "tool", false).is_err());
    assert!(run("runtime.set_bedrock_tunables", "proj-w3:tech_master", "tool", false).is_ok());
    assert!(run("runtime.set_bedrock_tunables", "human", "http", false).is_ok());

    assert!(run("plugin.promote", "proj-w3:worker", "http", true).is_err());
    assert!(run("plugin.promote", "human", "http", true).is_ok());
}

#[tokio::test]
async fn http_confirmed_default_false_and_plugin_promote_requires_receipt() {
    let root = TempRoot::new("http-guards");
    let rt = boot_rt(&root).await;

    let task = rt
        .create_task("t".into(), "d".into(), Some("proj-w3".into()), Some("proj-w3:worker".into()))
        .expect("task");

    let (st_rm_unconfirmed, _) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("task".into(), task.task_id.clone())),
        Json(json!({ "op": "remove" })),
    )
    .await;
    assert_eq!(st_rm_unconfirmed, StatusCode::FORBIDDEN);

    let (st_promote_missing, Json(promote_err)) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("plugin".into(), "plugin-demo".into())),
        Json(json!({ "op": "promote", "version": "1.2.3" })),
    )
    .await;
    assert_eq!(st_promote_missing, StatusCode::CONFLICT, "resp={promote_err}");
    assert!(
        promote_err["error"]
            .as_str()
            .is_some_and(|s| s.contains("REHEARSAL_RECEIPT_REQUIRED")),
        "resp={promote_err}"
    );

    rt.plugins
        .upgrade
        .record_rehearsal_receipt(
            "plugin-demo",
            "1.2.3",
            PluginKind::Tool,
            PluginRiskTier::Low,
            true,
            true,
            0,
            42,
            "passed".into(),
        )
        .expect("record receipt");

    let (st_promote_ok, Json(promote_ok)) = handle_op(
        State(Arc::clone(&rt)),
        AxumPath(("plugin".into(), "plugin-demo".into())),
        Json(json!({ "op": "promote", "version": "1.2.3" })),
    )
    .await;
    assert_eq!(st_promote_ok, StatusCode::OK, "resp={promote_ok}");
    assert_eq!(promote_ok["activeVersion"], "1.2.3");
}

#[tokio::test]
async fn agent_task_op_and_stop_enforce_ownership_and_inflight_children() {
    let root = TempRoot::new("ownership");
    let rt = boot_rt(&root).await;

    let parent = rt
        .create_task("parent".into(), "lead".into(), Some("proj-w3".into()), Some("proj-w3:explicit".into()))
        .expect("parent");
    let child = rt
        .create_task_with_parent(
            "child".into(),
            "work".into(),
            Some("proj-w3".into()),
            Some("proj-w3:worker-1".into()),
            Some(parent.task_id.clone()),
        )
        .expect("child");
    let unrelated = rt
        .create_task("other".into(), "work".into(), Some("proj-other".into()), Some("proj-other:worker-2".into()))
        .expect("unrelated");

    let err_other_op = rt
        .task_op_as(&unrelated.task_id, "proj-other:worker-2", &parent.task_id, "close", &json!({}))
        .expect_err("unrelated worker must not close another task");
    assert!(err_other_op.contains("TASK_OP_FORBIDDEN_NOT_OWNER_OR_LEADER"), "err={err_other_op}");

    let err_other_stop = rt
        .stop_task_as(&unrelated.task_id, "proj-other:worker-2", &parent.task_id, "bad")
        .expect_err("unrelated worker must not stop another task");
    assert!(err_other_stop.contains("TASK_OP_FORBIDDEN_NOT_OWNER_OR_LEADER"), "err={err_other_stop}");

    let mut parent_live = rt.store.snapshot().tasks[&parent.task_id].clone();
    parent_live.status = TaskStatus::ReadyForReview;
    parent_live.stage = TaskStage::ReadyForReview;
    rt.store.update_task_in_memory(parent_live);

    let err_close_parent = rt
        .task_op_as(&parent.task_id, "proj-w3:explicit", &parent.task_id, "close", &json!({}))
        .expect_err("parent agent must not close while child is queued");
    assert!(err_close_parent.contains("PARENT_CLOSE_BLOCKED_INFLIGHT_CHILDREN"), "err={err_close_parent}");

    let err_stop_parent = rt
        .stop_task_as(&parent.task_id, "proj-w3:explicit", &parent.task_id, "self stop")
        .expect_err("parent agent must not self-stop while child is queued");
    assert!(err_stop_parent.contains("PARENT_STOP_BLOCKED_INFLIGHT_CHILDREN"), "err={err_stop_parent}");

    // Leader may stop its own child, then close cleanly once child is terminal.
    rt.stop_task_as(&parent.task_id, "proj-w3:explicit", &child.task_id, "done")
        .expect("leader stops child");
    rt.task_op_as(&parent.task_id, "proj-w3:explicit", &parent.task_id, "close", &json!({}))
        .expect("parent closes once child is terminal");
}

#[tokio::test]
async fn session_id_turn_end_review_chat_queues_and_locked_inbox_persist() {
    let root = TempRoot::new("durability");
    let rt = boot_rt(&root).await;

    let (st, Json(resp)) = handle_ui_chat_submit(
        &rt,
        &json!({
            "agentKey": "proj-w3:explicit",
            "sessionId": "feature-branch-42",
            "input": "hello persistent session"
        }),
    );
    assert_eq!(st, StatusCode::OK, "resp={resp}");
    let tid = resp["taskId"].as_str().expect("taskId").to_string();

    stash_turn_end_review(
        &rt,
        &tid,
        &json!({
            "reviewVerdict": "pass",
            "reviewedTaskId": "task-target",
            "summary": "all good"
        }),
    );

    let rebuilt = rt
        .store
        .rebuild_task_snapshot_from_journal(&tid, mini_skeleton::projection::fold_legacy_journal_entry)
        .expect("rebuild")
        .expect("some task");
    assert_eq!(rebuilt.extra.get("sessionId").and_then(|v| v.as_str()), Some("feature-branch-42"));
    assert_eq!(rebuilt.extra.get("agentKey").and_then(|v| v.as_str()), Some("proj-w3:explicit"));
    assert_eq!(
        rebuilt
            .extra
            .get("lastTurnEndReview")
            .and_then(|v| v.get("reviewVerdict"))
            .and_then(|v| v.as_str()),
        Some("pass")
    );

    // Chat queue persistence across scheduler reconstruction.
    let q1 = rt.scheduler.enqueue_chat("proj-w3:explicit", "main", "first");
    let _q2 = rt.scheduler.enqueue_chat("proj-w3:explicit", "main", "second");
    let _ = rt.scheduler.edit_chat_queue_item(&q1.item_id, "first-edited");
    let reloaded = RunToYieldScheduler::with_store(8, 4, Arc::clone(&rt.store));
    let items = reloaded.list_chat_queue(Some("proj-w3:explicit"));
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].message, "first-edited");
    assert_eq!(items[1].message, "second");
    let merged = reloaded.merge_chat_queue("proj-w3:explicit").expect("merged");
    assert!(merged.message.contains("first-edited") && merged.message.contains("second"));
    let reloaded2 = RunToYieldScheduler::with_store(8, 4, Arc::clone(&rt.store));
    assert_eq!(reloaded2.list_chat_queue(Some("proj-w3:explicit")).len(), 1);
    assert!(reloaded2.delete_chat_queue_item(&merged.item_id));
    let reloaded3 = RunToYieldScheduler::with_store(8, 4, Arc::clone(&rt.store));
    assert!(reloaded3.list_chat_queue(Some("proj-w3:explicit")).is_empty());

    // Concurrent locked inbox mutations lose zero messages.
    let mut handles = Vec::new();
    for i in 0..8usize {
        let store = Arc::clone(&rt.store);
        handles.push(thread::spawn(move || {
            for j in 0..5usize {
                store
                    .update_agent_inbox_locked(|inbox| {
                        inbox.push(AgentInboxMessage {
                            item_id: format!("inb-{i}-{j}"),
                            to_agent_key: "proj-w3:explicit".into(),
                            from_agent_key: "proj-w3:worker".into(),
                            project_id: Some("proj-w3".into()),
                            subject: Some("ping".into()),
                            body: "hello".into(),
                            status: "pending".into(),
                            created_at: "2027-01-02T00:00:00Z".into(),
                            delivered_at: None,
                            extra: BTreeMap::new(),
                        });
                    })
                    .expect("update inbox");
            }
        }));
    }
    for h in handles {
        h.join().expect("thread join");
    }
    let inbox = rt.store.load_agent_inbox().expect("load inbox");
    assert_eq!(inbox.len(), 40);
}
