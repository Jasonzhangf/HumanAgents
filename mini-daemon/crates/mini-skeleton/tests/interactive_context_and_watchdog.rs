//! Integration tests for interactive agent context injection (`<recent-session-conversation>`,
//! `<project-live-state>`), real `/api/agents/{key}/debug-context`, and table-driven
//! Leader downstream supervision / anti-deadlock watchdog (`reconcile_stalled_tasks`).

use mini_config::{MessageRole, TaskStage, TaskStatus};
use mini_skeleton::context_assembly::assemble_or_resume_turn_context;
use mini_skeleton::dag_executor::ProviderMode;
use mini_skeleton::http::build_app_router;
use mini_skeleton::queue_pump::reconcile_stalled_tasks;
use mini_skeleton::runtime::{MiniRuntime, MiniRuntimeConfig};
use mini_skeleton::turn_loop::MultiTurnRequest;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-ctx-wd-{tag}-{}-{}",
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

async fn boot_rt(data_root: PathBuf) -> Arc<MiniRuntime> {
    let mut cfg = MiniRuntimeConfig::for_data_root(data_root);
    cfg.provider_mode = ProviderMode::FakeEcho;
    MiniRuntime::boot(cfg).await.expect("boot rt")
}

#[tokio::test]
async fn interactive_context_injects_recent_chat_and_project_state_and_debug_context_is_real() {
    let tmp = TempDir::new("ctx");
    let rt = boot_rt(tmp.0.clone()).await;

    // Seed prior chat history for explicit agent.
    rt.store
        .append_chat_message_envelope(
            "proj-c:explicit",
            "main",
            "user",
            "先审计 v4 bug 列表",
            None,
        )
        .expect("seed user chat");
    rt.store
        .append_chat_message_envelope(
            "proj-c:explicit",
            "main",
            "assistant",
            "已完成审计，发现 3 条可关闭和 5 条待修。",
            None,
        )
        .expect("seed assistant chat");
    rt.store
        .append_chat_message_envelope(
            "proj-c:explicit",
            "main",
            "user",
            "开始执行",
            None,
        )
        .expect("seed current user chat");

    let other_task = rt
        .create_task(
            "V4 bug repair".into(),
            "fix bugs".into(),
            Some("proj-c".into()),
            Some("proj-c:worker-fix".into()),
        )
        .expect("seed project task");
    let cur_task = rt
        .create_task(
            "开始执行".into(),
            "开始执行".into(),
            Some("proj-c".into()),
            Some("proj-c:explicit".into()),
        )
        .expect("create explicit task");

    let pinned = rt.declarative.snapshot();
    let req_exp = MultiTurnRequest {
        task_id: cur_task.task_id.clone(),
        agent_key: "proj-c:explicit".into(),
        session_id: "main".into(),
        role: "explicit".into(),
        project_id: Some("proj-c".into()),
        message: "开始执行".into(),
        workspace_root: Some(tmp.0.clone()),
        max_steps: 4,
        delay_ms: None,
        estimated_context_tokens: None,
        context_window_tokens: Some(262_144),
        scripted_steps: Vec::new(),
        record_user_chat: false,
    };
    let assembled_exp = assemble_or_resume_turn_context(&rt, &pinned, &req_exp, &tmp.0, &[]);
    let joined_exp: String = assembled_exp
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined_exp.contains("<recent-session-conversation session=\"main\">"),
        "missing recent session conversation: {joined_exp}"
    );
    assert!(joined_exp.contains("已完成审计，发现 3 条可关闭和 5 条待修。"));
    assert!(joined_exp.contains("<project-live-state>"));
    assert!(joined_exp.contains(&other_task.task_id));

    // Worker role must NOT receive <recent-session-conversation>, and BP1 shared prefix matches.
    let req_worker = MultiTurnRequest {
        role: "worker".into(),
        agent_key: "proj-c:worker-fix".into(),
        ..req_exp.clone()
    };
    let assembled_w = assemble_or_resume_turn_context(&rt, &pinned, &req_worker, &tmp.0, &[]);
    assert_eq!(
        assembled_exp.system.shared_prefix,
        assembled_w.system.shared_prefix
    );
    let joined_w: String = assembled_w
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!joined_w.contains("<recent-session-conversation"));

    // Real HTTP /api/agents/{key}/debug-context contract.
    let app = build_app_router(Arc::clone(&rt));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let srv = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("srv err: {e}");
        }
    });
    let dbg: Value = reqwest::Client::new()
        .get(format!("http://{addr}/api/agents/proj-c:explicit/debug-context"))
        .send()
        .await
        .expect("get debug-context")
        .json()
        .await
        .expect("json");
    assert_eq!(dbg["ok"], true);
    assert!(dbg["taskLayers"].as_array().is_some_and(|a| a.len() == 10));
    assert!(dbg["liveContext"]["messageCount"].as_u64().unwrap_or(0) >= 2);
    assert!(dbg["liveContext"]["byRole"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(dbg["view"]["contextBudget"]["usedTokens"].as_u64().unwrap_or(0) > 0);
    assert!(dbg["view"]["contextBudget"]["windowTokens"].as_u64().unwrap_or(0) > 0);
    assert!(dbg["view"]["staticSections"]["tools"].as_array().is_some_and(|a| !a.is_empty()));

    srv.abort();
    rt.shutdown().await;
}

#[tokio::test]
async fn leader_watchdog_breaks_ready_for_review_deadlock_and_respects_cooldown() {
    let tmp = TempDir::new("watchdog");
    let rt = boot_rt(tmp.0.clone()).await;

    let stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(240)).to_rfc3339();
    let leader = rt
        .create_task(
            "Leader".into(),
            "supervise".into(),
            Some("proj-w".into()),
            Some("proj-w:implicit".into()),
        )
        .expect("create leader");
    let child = rt
        .create_task(
            "Child review".into(),
            "work".into(),
            Some("proj-w".into()),
            Some("proj-w:worker-1".into()),
        )
        .expect("create child");

    rt.store
        .cas_update_task(&leader.task_id, leader.owner_epoch, |t| {
            t.status = TaskStatus::Waiting;
            t.stage = TaskStage::WaitingUser;
            t.updated_at = stale_ts.clone();
        })
        .expect("set leader waiting");
    rt.store
        .cas_update_task(&child.task_id, child.owner_epoch, |t| {
            t.parent_task_id = Some(leader.task_id.clone());
            t.status = TaskStatus::ReadyForReview;
            t.stage = TaskStage::ReadyForReview;
            t.updated_at = stale_ts.clone();
        })
        .expect("set child ready_for_review");
    // cas_update_task overwrites updated_at with Utc::now(); restore stale_ts in memory.
    let mut l_mem = rt.store.snapshot().tasks[&leader.task_id].clone();
    l_mem.updated_at = stale_ts.clone();
    rt.store.update_task_in_memory(l_mem);
    let mut c_mem = rt.store.snapshot().tasks[&child.task_id].clone();
    c_mem.updated_at = stale_ts.clone();
    rt.store.update_task_in_memory(c_mem);

    reconcile_stalled_tasks(&rt);

    let after_leader = rt.store.snapshot().tasks[&leader.task_id].clone();
    let after_child = rt.store.snapshot().tasks[&child.task_id].clone();
    assert_eq!(after_leader.status, TaskStatus::Queued, "leader must wake to break deadlock");
    assert_eq!(after_child.status, TaskStatus::ReadyForReview, "child must NEVER be killed");
    assert!(after_leader.extra.get("lastSupervisionWakeMs").is_some());
    let j = rt.store.read_journal(&leader.task_id).expect("read leader journal");
    assert!(
        j.records.iter().any(|e| {
            e.kind == "task.steered"
                && e.data
                    .get("message")
                    .and_then(Value::as_str)
                    .is_some_and(|m| m.contains("[Downstream Watchdog Snapshot]") && m.contains("unconsumed_handoff"))
        }),
        "missing watchdog snapshot steer entry"
    );

    // Active Running child idle > 180s triggers child_stalled_check once, then respects cooldown.
    let mut c_run = rt.store.snapshot().tasks[&child.task_id].clone();
    c_run.status = TaskStatus::Running;
    c_run.stage = TaskStage::Executing;
    c_run.updated_at = stale_ts.clone();
    rt.store.update_task_in_memory(c_run);
    let _rx = rt.scheduler.register_active(&child.task_id, Some("proj-w".into()), "proj-w:worker-1".into());
    let mut l2 = rt.store.snapshot().tasks[&leader.task_id].clone();
    l2.status = TaskStatus::Waiting;
    l2.stage = TaskStage::WaitingUser;
    l2.updated_at = stale_ts.clone();
    l2.extra.remove("lastSupervisionWakeMs");
    rt.store.update_task_in_memory(l2);

    reconcile_stalled_tasks(&rt);
    let woken = rt.store.snapshot().tasks[&leader.task_id].clone();
    assert_eq!(woken.status, TaskStatus::Queued);
    let j2 = rt.store.read_journal(&leader.task_id).expect("read leader journal 2");
    assert!(j2.records.iter().any(|e| {
        e.data
            .get("message")
            .and_then(Value::as_str)
            .is_some_and(|m| m.contains("child_stalled_check"))
    }));

    // Immediately setting Waiting again must respect cooldown and NOT re-wake yet.
    let mut l3 = rt.store.snapshot().tasks[&leader.task_id].clone();
    l3.status = TaskStatus::Waiting;
    l3.stage = TaskStage::WaitingUser;
    l3.updated_at = stale_ts;
    rt.store.update_task_in_memory(l3);
    reconcile_stalled_tasks(&rt);
    assert_eq!(rt.store.snapshot().tasks[&leader.task_id].status, TaskStatus::Waiting);

    rt.shutdown().await;
}
