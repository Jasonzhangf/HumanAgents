//! Core kernel E2E tests for `mini-skeleton` (`humanagent-mini`).
//! Covers declarative hot-reload, DAG safety, Cordis cascade, upgrade gates, and boot recovery.

mod common;

use axum::http::StatusCode;
use common::TempRoot;
use mini_config::{
    BugKind, BugRecord, BugStatus, CordisScopeKind, TaskCategory,
    TaskKind, TaskSnapshot, TaskStage, TaskStatus,
};
use mini_skeleton::dag_executor::{check_command_safety, check_path_safety, HandleArena, ProviderMode, TurnRequest};
use mini_skeleton::declarative_host::validate_dag_json;
use mini_skeleton::http::build_app_router;
use mini_skeleton::plugin_host::{CascadeMode, CordisRegistry, FiberEffect, SubmitUpgradeRequest};
use mini_skeleton::runtime::{MiniRuntime, MiniRuntimeConfig};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::time::{sleep, Duration};

fn write_json(path: &Path, val: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, serde_json::to_vec_pretty(val).expect("serialize")).expect("write json");
}

#[tokio::test]
async fn declarative_hot_reload_epoch_pinning_fail_closed_and_rollback() {
    let tmp = TempRoot::new("decl-epoch");
    let mut cfg = MiniRuntimeConfig::for_data_root(tmp.path().to_path_buf());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt = MiniRuntime::boot(cfg).await.expect("boot runtime");

    // Start slow in-flight turn on embedded v1 (revision 1).
    let rt_slow = Arc::clone(&rt);
    let slow_task = tokio::spawn(async move {
        rt_slow
            .run_turn(TurnRequest {
                task_id: "slow-1".to_string(),
                message: "hold open".to_string(),
                role: "explicit".to_string(),
                workspace_root: None,
                delay_ms: Some(180),
                tool_calls: Vec::new(),
                estimated_context_tokens: None,
                context_window_tokens: None,
            })
            .await
            .expect("slow turn succeeds")
    });

    // Give slow turn time to pin v1 snapshot.
    sleep(Duration::from_millis(40)).await;

    // Write valid overlay v2 and hot-reload.
    let decl_dir = tmp.path().join("declarative");
    write_json(
        &decl_dir.join("overlay.json"),
        &json!({
            "bundleId": "hot-reloaded-v2",
            "revision": 2,
            "rolePrompts": {
                "explicit": {
                    "role": "explicit",
                    "systemPrefix": "Reloaded v2 prefix.",
                    "allowedTools": ["read_file", "turn.end"],
                    "readOnly": false
                }
            }
        }),
    );
    let status = rt.declarative.reload().expect("valid reload succeeds");
    assert_eq!(status.revision, 2);
    assert_eq!(status.bundle_id, "hot-reloaded-v2");

    // Immediately run a new fast turn; it MUST pick up rev 2!
    let fast = rt
        .run_turn(TurnRequest {
            task_id: "fast-2".to_string(),
            message: "after reload".to_string(),
            role: "explicit".to_string(),
            workspace_root: None,
            delay_ms: None,
            tool_calls: Vec::new(),
            estimated_context_tokens: None,
            context_window_tokens: None,
        })
        .await
        .expect("fast turn succeeds");
    assert_eq!(fast.pinned_bundle_revision, 2);

    // Wait for slow turn; it MUST have completed on rev 1!
    let slow = slow_task.await.expect("join slow turn");
    assert_eq!(slow.pinned_bundle_revision, 1);

    // Fail-Closed: cyclic DAG MUST be rejected and live snapshot MUST remain rev 2!
    write_json(
        &decl_dir.join("graphs").join("reasoning_turn.graph.json"),
        &json!({
            "id": "cyclic",
            "version": "9.9.9",
            "nodes": [
                { "id": "A", "operator": "op.a", "output": { "id": "oa", "schema": "Object" } },
                { "id": "B", "operator": "op.b", "output": { "id": "ob", "schema": "Object" } }
            ],
            "edges": [
                { "from": "A", "to": "B" },
                { "from": "B", "to": "A" }
            ],
            "outputs": ["ob"]
        }),
    );
    assert!(rt.declarative.reload().is_err(), "cyclic DAG must fail closed");
    assert_eq!(rt.declarative.status().revision, 2);

    // Remove cyclic graph, inject conflicting policy override -> MUST also fail closed!
    fs::remove_file(decl_dir.join("graphs").join("reasoning_turn.graph.json")).expect("rm cyclic");
    write_json(
        &decl_dir.join("policies.json"),
        &json!({
            "mini_config.permission_matrix": {
                "tableId": "mini_config.permission_matrix",
                "enabled": true,
                "rules": [
                    { "actor": "worker", "channel": "tool", "target": "exec_command", "effect": "allow" },
                    { "actor": "worker", "channel": "tool", "target": "exec_command", "effect": "deny" }
                ]
            }
        }),
    );
    assert!(
        rt.declarative.reload().is_err(),
        "conflicting policy override must fail closed"
    );
    assert_eq!(rt.declarative.status().revision, 2);

    // Rollback reverts cleanly back to embedded-v1!
    let rolled = rt.declarative.rollback().expect("rollback succeeds");
    assert_eq!(rolled.active_version, "embedded-v1");
    assert_eq!(rolled.revision, 1);
}

#[test]
fn dag_validator_and_handle_arena_and_host_safety() {
    // SESE violation: two entry nodes
    let bad = json!({
        "id": "bad",
        "version": "1.0.0",
        "nodes": [
            { "id": "A", "operator": "op.a", "output": { "id": "oa" } },
            { "id": "B", "operator": "op.b", "output": { "id": "ob" } }
        ],
        "edges": [],
        "outputs": ["oa"]
    });
    assert!(validate_dag_json(&bad, "bad.json").is_err());

    // HandleArena zero-copy Arc roundtrip
    let mut arena = HandleArena::default();
    let payload = Arc::new("large-shared-buffer".to_string());
    let h = arena.insert_arc(Arc::clone(&payload));
    let got = arena.get::<String>(h).expect("get handle");
    assert!(Arc::ptr_eq(&payload, &got));

    // Host safety red-lines
    assert!(check_command_safety("rm -rf /").is_err());
    assert!(check_command_safety("mkfs.ext4 /dev/sda").is_err());
    assert!(check_command_safety("diskutil eraseDisk APFS foo disk1").is_err());
    assert!(check_command_safety("tmux kill-server").is_err());
    assert!(check_command_safety("cat ~/.ssh/id_rsa").is_err());
    assert!(check_path_safety(Path::new("/Users/me/.aws/credentials")).is_err());
    assert!(check_command_safety("echo hello").is_ok());
    assert!(check_command_safety("rm -rf /Volumes/extension/tmp/humanagent/test-dir").is_ok());
}

#[test]
fn cordis_lifo_and_cascade_modes() {
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut reg = CordisRegistry::new_with_root();
    reg.spawn("p", Some("kernel:root"), CordisScopeKind::PluginSlot, "p", "p");
    reg.spawn("c1", Some("p"), CordisScopeKind::TaskTurn, "c1", "c1");

    for label in ["eff-1", "eff-2", "eff-3"] {
        let l = Arc::clone(&log);
        let lbl = label.to_string();
        reg.attach_effect("p", FiberEffect::new(label, move || {
            l.lock().expect("lock").push(lbl);
            Ok(())
        }))
        .expect("attach");
    }
    let l_child = Arc::clone(&log);
    reg.attach_effect("c1", FiberEffect::new("child-eff", move || {
        l_child.lock().expect("lock").push("child-eff".to_string());
        Ok(())
    }))
    .expect("attach child");

    // ShadowDrainInPlace drains only parent effects LIFO, leaving child active.
    let rep = reg
        .dispose_with_mode("p", CascadeMode::ShadowDrainInPlace)
        .expect("shadow drain");
    assert_eq!(rep.lifo_effects_executed, vec!["eff-3", "eff-2", "eff-1"]);
    assert_eq!(rep.affected_fibers, vec!["p"]);

    // CascadeSuspendDependents unwinds child before parent.
    let l2 = Arc::clone(&log);
    reg.attach_effect("p", FiberEffect::new("p-final", move || {
        l2.lock().expect("lock").push("p-final".to_string());
        Ok(())
    }))
    .expect("attach p-final");
    let rep2 = reg
        .dispose_with_mode("p", CascadeMode::CascadeSuspendDependents)
        .expect("cascade");
    assert_eq!(rep2.affected_fibers, vec!["c1", "p"]);
    assert_eq!(rep2.lifo_effects_executed, vec!["child-eff", "p-final"]);
}

#[tokio::test]
async fn upgrade_gates_ui_swap_and_boot_recovery_quarantine() {
    let tmp = TempRoot::new("gates-boot");

    // Seed a poison-pill task (crash_count = 5) and a healthy Running task with unknown extra field!
    let poison_dir = tmp.path().join("tasks").join("task-poison");
    fs::create_dir_all(&poison_dir).expect("mkdir poison");
    let mut poison_extra = BTreeMap::new();
    poison_extra.insert("futureField".to_string(), json!("keep-me"));
    let poison_task = TaskSnapshot {
        task_id: "task-poison".to_string(),
        title: "poison".to_string(),
        directive: "boom".to_string(),
        project_id: Some("demo".to_string()),
        parent_task_id: None,
        ticket_id: None,
        bug_ids: Vec::new(),
        status: TaskStatus::Running,
        stage: TaskStage::Executing,
        category: TaskCategory::Standard,
        kind: TaskKind::Work,
        current_owner: "demo:explicit".to_string(),
        creator_id: "human".to_string(),
        owner_epoch: 2,
        turn_count: 1,
        crash_count: 5,
        retry_count: 0,
        quarantined: false,
        pending_ask: None,
        pending_approval: None,
        last_error: None,
        checkpoints: Vec::new(),
        review_receipts: Vec::new(),
        created_at: "2026-12-31T00:00:00Z".to_string(),
        updated_at: "2026-12-31T00:00:00Z".to_string(),
        extra: poison_extra,
    };
    write_json(&poison_dir.join("snapshot.json"), &json!(poison_task));

    let healthy_dir = tmp.path().join("tasks").join("task-ok");
    fs::create_dir_all(&healthy_dir).expect("mkdir ok");
    let mut ok_task = poison_task.clone();
    ok_task.task_id = "task-ok".to_string();
    ok_task.crash_count = 0;
    write_json(&healthy_dir.join("snapshot.json"), &json!(ok_task));

    let rt = MiniRuntime::boot(MiniRuntimeConfig::for_data_root(tmp.path().to_path_buf()))
        .await
        .expect("boot runtime");

    let boot_report = rt.boot_report_snapshot();
    assert_eq!(boot_report.scanned_tasks, 2);
    assert_eq!(boot_report.quarantined_tasks, vec!["task-poison"]);
    assert_eq!(boot_report.requeued_tasks, 1);

    let snap = rt.store.snapshot();
    let recovered_poison = snap.tasks.get("task-poison").expect("poison present");
    assert!(recovered_poison.quarantined);
    assert_eq!(recovered_poison.status, TaskStatus::Blocked);
    assert_eq!(recovered_poison.owner_epoch, 3);
    assert_eq!(
        recovered_poison.extra.get("futureField"),
        Some(&json!("keep-me"))
    );
    let recovered_ok = snap.tasks.get("task-ok").expect("ok present");
    assert_eq!(recovered_ok.status, TaskStatus::Queued);

    // Gate 1: non-TechMaster cannot write upgrade_inbox.json
    assert!(rt
        .plugins
        .upgrade
        .submit_request(SubmitUpgradeRequest {
            actor: "worker".to_string(),
            target_plugin: "plugin-qqbot".to_string(),
            category: "feature".to_string(),
            summary: "nope".to_string(),
            desired_capability: "x".to_string(),
            evidence_refs: Vec::new(),
            auto_promote_low_risk: false,
        })
        .is_err());

    let entry = rt
        .plugins
        .upgrade
        .submit_request(SubmitUpgradeRequest {
            actor: "humanagent:tech_master".to_string(),
            target_plugin: "plugin-qqbot".to_string(),
            category: "feature".to_string(),
            summary: "add retry".to_string(),
            desired_capability: "retry".to_string(),
            evidence_refs: Vec::new(),
            auto_promote_low_risk: false,
        })
        .expect("tech_master gate1 allowed");

    // Gate 2: non-UI approval blocked
    assert!(rt
        .plugins
        .upgrade
        .decide_request(&entry.request_id, "worker", "tool", true, None)
        .is_err());
    let approved = rt
        .plugins
        .upgrade
        .decide_request(&entry.request_id, "human", "ui", true, None)
        .expect("human ui gate2 allowed");
    assert_eq!(approved.status, mini_config::UpgradeStatus::Approved);

    // --ui-only atomic swap validation & live swap
    let bad_ui = tmp.path().join("ui-bad");
    fs::create_dir_all(&bad_ui).expect("mkdir bad ui");
    assert!(rt.plugins.upgrade.swap_ui_bundle(&bad_ui, "v0").is_err());

    let ui_v1 = tmp.path().join("ui-v1");
    fs::create_dir_all(&ui_v1).expect("mkdir ui v1");
    fs::write(ui_v1.join("index.html"), "<!doctype html><html><body>UI-V1</body></html>")
        .expect("write ui v1");
    rt.plugins
        .upgrade
        .swap_ui_bundle(&ui_v1, "ui-1")
        .expect("swap ui v1");

    // Preserve bug record roundtrip with extra field
    rt.append_bug(BugRecord {
        bug_id: "BUG-TEST-1".to_string(),
        project_id: "demo".to_string(),
        kind: BugKind::Bug,
        title: "sample".to_string(),
        description: "desc".to_string(),
        status: BugStatus::Open,
        severity: None,
        source: "test".to_string(),
        reopen_count: 0,
        tags: Vec::new(),
        evidence: Vec::new(),
        linked_ticket_ids: Vec::new(),
        resolution: None,
        created_by: "human".to_string(),
        created_at: "2026-12-31T00:00:00Z".to_string(),
        updated_at: "2026-12-31T00:00:00Z".to_string(),
        extra: BTreeMap::from([("schemaExt".to_string(), json!(42))]),
    })
    .expect("append bug");

    // HTTP router assertions using hyper/axum service directly via `tower` isn't needed — bind ephemeral port!
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = build_app_router(Arc::clone(&rt));
    let server = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("serve err: {err}");
        }
    });

    let client = reqwest::Client::new();
    let health = client
        .get(format!("http://{addr}/api/health"))
        .send()
        .await
        .expect("health req");
    assert_eq!(health.status(), StatusCode::OK);

    // Optional plugin route returns explicit 503 PLUGIN_UNAVAILABLE when removed.
    let qq = client
        .post(format!("http://{addr}/api/qqbot/inbound"))
        .json(&json!({ "text": "hi" }))
        .send()
        .await
        .expect("qq req");
    assert_eq!(qq.status(), StatusCode::SERVICE_UNAVAILABLE);
    let qq_body: Value = qq.json().await.expect("qq json");
    assert_eq!(qq_body["error"], "PLUGIN_UNAVAILABLE");

    // Plugin mode with no backend loaded returns 503 PLUGIN_UNAVAILABLE on /api/chat.
    let chat = client
        .post(format!("http://{addr}/api/chat"))
        .json(&json!({ "message": "hello" }))
        .send()
        .await
        .expect("chat req");
    assert_eq!(chat.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Static UI serves swapped v1 content.
    let ui_resp = client
        .get(format!("http://{addr}/"))
        .send()
        .await
        .expect("ui req");
    assert!(ui_resp.text().await.expect("ui text").contains("UI-V1"));

    // Uniform /api/query returns our bug with unknown field preserved.
    let query_resp: Value = client
        .get(format!("http://{addr}/api/query/bug/all"))
        .send()
        .await
        .expect("query req")
        .json()
        .await
        .expect("query json");
    assert_eq!(query_resp["items"][0]["schemaExt"], 42);

    server.abort();
}
