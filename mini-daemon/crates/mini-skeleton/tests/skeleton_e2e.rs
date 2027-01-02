//! End-to-end tests for `mini-skeleton` (`humanagent-mini`).
//! Strictly uses `/Volumes/extension/tmp/humanagent/mini-daemon-skeleton-*` (never `/tmp` or live `~/.humanagent`).

use axum::http::StatusCode;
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
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::time::{sleep, Duration};

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(label: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-daemon-skeleton-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).expect("create temp test root");
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("[test cleanup warn] {}: {err}", self.0.display());
            }
        }
    }
}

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

fn target_bin_dir() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    exe.parent()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
        .expect("target debug dir")
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .expect("workspace root")
}

#[tokio::test]
async fn wasm_both_abis_and_auto_rollback_on_faulty_v2() {
    let tmp = TempRoot::new("wasm-abis");
    let rt = MiniRuntime::boot(MiniRuntimeConfig::for_data_root(tmp.path().to_path_buf()))
        .await
        .expect("boot");
    let dist = workspace_root().join("plugins/wasm-chips/dist");
    if !dist.join("wasm_chip_v1.wasm").is_file()
        || !dist.join("wasm_chip_v2_faulty.wasm").is_file()
        || !dist.join("wasm_chip_legacy.wasm").is_file()
    {
        let status = std::process::Command::new("bash")
            .arg(workspace_root().join("plugins/wasm-chips/build.sh"))
            .status()
            .expect("run wasm-chips/build.sh");
        assert!(status.success(), "wasm-chips/build.sh failed: {status}");
    }
    let v1_bytes = fs::read(dist.join("wasm_chip_v1.wasm")).expect("read v1 wasm");
    let v2_bytes = fs::read(dist.join("wasm_chip_v2_faulty.wasm")).expect("read v2 wasm");
    let legacy_bytes = fs::read(dist.join("wasm_chip_legacy.wasm")).expect("read legacy wasm");

    // 1. Standard appsdk-chip-wasm/v1 ABI
    let abi1 = rt
        .plugins
        .wasm
        .install_version("policy-chip", "1.0.0", &v1_bytes, true, true)
        .expect("install v1");
    assert_eq!(abi1, mini_skeleton::plugin_host::WasmAbiKind::AppsdkChipV1);
    let r1 = rt
        .plugins
        .wasm
        .eval_slot("policy-chip", None, b"{\"role\":\"explicit\",\"mode\":\"ok\"}", b"{\"key\":\"role\"}", 2)
        .expect("eval v1");
    assert!(r1.ok, "v1 eval should succeed: {:?}", r1.error);
    assert!(r1.fuel_consumed > 0);

    // 2. Faulty v2 triggers unconditional mini-rollback flip back to 1.0.0 LKG
    let abi2 = rt
        .plugins
        .wasm
        .install_version("policy-chip", "2.0.0-bad", &v2_bytes, true, false)
        .expect("install v2");
    assert_eq!(abi2, mini_skeleton::plugin_host::WasmAbiKind::AppsdkChipV1);
    let fail1 = rt
        .plugins
        .wasm
        .eval_slot("policy-chip", None, b"{}", b"{}", 2)
        .expect("eval v2 fault 1");
    assert!(!fail1.ok);
    assert_eq!(fail1.rolled_back_to, None);
    let fail2 = rt
        .plugins
        .wasm
        .eval_slot("policy-chip", None, b"{}", b"{}", 2)
        .expect("eval v2 fault 2");
    assert!(!fail2.ok);
    assert_eq!(fail2.rolled_back_to.as_deref(), Some("1.0.0"));
    assert_eq!(
        rt.plugins.wasm.slot_status("policy-chip").active_version.as_deref(),
        Some("1.0.0")
    );
    let recovered = rt
        .plugins
        .wasm
        .eval_slot("policy-chip", None, b"{\"mode\":\"ok\"}", b"{\"key\":\"mode\"}", 2)
        .expect("eval after rollback");
    assert!(recovered.ok);

    // 3. Legacy ha_alloc / ha_eval ABI
    let abi_leg = rt
        .plugins
        .wasm
        .install_version("legacy-chip", "0.9.0", &legacy_bytes, true, true)
        .expect("install legacy");
    assert_eq!(abi_leg, mini_skeleton::plugin_host::WasmAbiKind::LegacyHaV0);
    let r_leg = rt
        .plugins
        .wasm
        .eval_slot("legacy-chip", None, b"", b"hello-legacy", 2)
        .expect("eval legacy");
    assert!(r_leg.ok, "legacy eval failed: {:?}", r_leg.error);
    assert!(!r_leg.output_text.is_empty());
}

#[tokio::test]
async fn sidecar_uds_handshake_compat_reject_drain_and_unload() {
    let tmp = TempRoot::new("sidecar-uds");
    let bin = target_bin_dir().join("plugin-http-llm");
    if !bin.is_file() {
        eprintln!("skipping sidecar test: {} not built", bin.display());
        return;
    }
    let manifest_raw = fs::read_to_string(
        workspace_root().join("plugins/plugin-http-llm/plugin.manifest.json"),
    )
    .expect("read manifest");
    let mut manifest: mini_config::PluginManifest =
        serde_json::from_str(&manifest_raw).expect("parse manifest");

    let rt = MiniRuntime::boot(MiniRuntimeConfig::for_data_root(tmp.path().to_path_buf()))
        .await
        .expect("boot");

    // 1. Fail-Closed reject incompatible protocol major BEFORE activation!
    let mut bad_env = BTreeMap::new();
    bad_env.insert("HA_ECHO_MODE".to_string(), "1".to_string());
    bad_env.insert("HA_PLUGIN_PROTOCOL_MAJOR".to_string(), "99".to_string());
    let rej = rt
        .plugins
        .stage_and_activate_sidecar(manifest.clone(), &bin, &bad_env, &[])
        .await;
    assert!(rej.is_err(), "major=99 must be rejected fail-closed");
    assert!(rej.unwrap_err().contains("INCOMPATIBLE_PLUGIN"));
    assert!(!rt.plugins.has_active_sidecar("plugin-http-llm").await);

    // 2. Activate compatible v1 and execute real declarative turn through Sidecar!
    let mut ok_env = BTreeMap::new();
    ok_env.insert("HA_ECHO_MODE".to_string(), "1".to_string());
    ok_env.insert("HA_PLUGIN_VERSION".to_string(), "1.0.0".to_string());
    manifest.version = "1.0.0".to_string();
    rt.plugins
        .stage_and_activate_sidecar(manifest.clone(), &bin, &ok_env, &[])
        .await
        .expect("activate v1");

    let out = rt
        .run_turn(TurnRequest {
            task_id: "t-sidecar".to_string(),
            message: "ping sidecar".to_string(),
            role: "explicit".to_string(),
            workspace_root: None,
            delay_ms: None,
            tool_calls: Vec::new(),
            estimated_context_tokens: None,
            context_window_tokens: None,
        })
        .await
        .expect("sidecar turn");
    assert_eq!(out.backend_used, "plugin-http-llm");

    // 3. Hot-swap to v2 (triggers graceful drain of v1 in background).
    manifest.version = "2.0.0".to_string();
    ok_env.insert("HA_PLUGIN_VERSION".to_string(), "2.0.0".to_string());
    let swap = rt
        .plugins
        .stage_and_activate_sidecar(manifest.clone(), &bin, &ok_env, &[])
        .await
        .expect("swap to v2");
    assert_eq!(swap["version"], "2.0.0");
    assert_eq!(swap["drainingVersion"], "1.0.0");

    // 4. Unload removes active sidecar cleanly and turns return PLUGIN_UNAVAILABLE.
    rt.plugins.unload_plugin("plugin-http-llm").await.expect("unload");
    let err = rt
        .run_turn(TurnRequest {
            task_id: "t-after-unload".to_string(),
            message: "should fail".to_string(),
            role: "explicit".to_string(),
            workspace_root: None,
            delay_ms: None,
            tool_calls: Vec::new(),
            estimated_context_tokens: None,
            context_window_tokens: None,
        })
        .await
        .expect_err("no plugin loaded");
    assert_eq!(err.code, "PLUGIN_UNAVAILABLE");

    rt.shutdown().await;
}

#[tokio::test]
async fn humanagent_mini_binary_serves_health_and_exits_cleanly() {
    let tmp = TempRoot::new("bin-smoke");
    let bin = target_bin_dir().join("humanagent-mini");
    if !bin.is_file() {
        eprintln!("skipping binary smoke: {} not built", bin.display());
        return;
    }

    let mut child = tokio::process::Command::new(&bin)
        .args([
            "serve",
            "--data-root",
            &tmp.path().display().to_string(),
            "--bind",
            "127.0.0.1:0",
            "--provider-mode",
            "fake",
        ])
        .spawn()
        .expect("spawn humanagent-mini");

    let addr_file = tmp.path().join("daemon.addr");
    let mut url = None;
    for _ in 0..50 {
        if let Ok(raw) = fs::read_to_string(&addr_file) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                url = Some(trimmed.to_string());
                break;
            }
        }
        sleep(Duration::from_millis(50)).await;
    }
    let base = url.expect("daemon.addr should be written");
    let client = reqwest::Client::new();
    let health: Value = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .expect("GET /api/health")
        .json()
        .await
        .expect("parse health json");
    assert_eq!(health["ok"], true);
    assert_eq!(health["kernel"], "mini-daemon");

    let chat: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({ "message": "hello binary" }))
        .send()
        .await
        .expect("POST /api/chat")
        .json()
        .await
        .expect("parse chat json");
    assert_eq!(chat["ok"], true);
    assert_eq!(chat["backendUsed"], "kernel-echo");

    // Clean shutdown
    child.kill().await.expect("kill child");
    child.wait().await.expect("wait child");
}

#[tokio::test]
async fn wave2_multi_turn_tools_idempotency_and_deferred_domains() {
    let tmp = TempRoot::new("wave2-mt");
    let mut cfg = MiniRuntimeConfig::for_data_root(tmp.path().to_path_buf());
    cfg.provider_mode = ProviderMode::FakeEcho;
    let rt = MiniRuntime::boot(cfg).await.expect("boot");

    // 1. Multi-turn scripted loop: write_file -> read_file -> turn.end (with Reconcile-Before-Act dedup)
    let out = rt
        .run_multi_turn(mini_skeleton::MultiTurnRequest {
            task_id: "mt-1".to_string(),
            agent_key: "global:ceo".to_string(),
            session_id: "main".to_string(),
            role: "explicit".to_string(),
            project_id: Some("demo".to_string()),
            message: "create note and finish".to_string(),
            workspace_root: Some(tmp.path().to_path_buf()),
            max_steps: 6,
            delay_ms: None,
            estimated_context_tokens: None,
            context_window_tokens: None,
            scripted_steps: vec![
                json!({
                    "text": "writing note",
                    "toolCalls": [
                        {
                            "id": "tc-write-1",
                            "name": "write_file",
                            "arguments": { "path": "hello.txt", "content": "wave2-ok" }
                        },
                        {
                            "id": "tc-write-1",
                            "name": "write_file",
                            "arguments": { "path": "hello.txt", "content": "should-be-deduped" }
                        }
                    ]
                }),
                json!({
                    "text": "done writing",
                    "toolCalls": [
                        { "id": "tc-end-1", "name": "turn.end", "arguments": { "summary": "all done" } }
                    ]
                }),
            ],
            record_user_chat: true,
        })
        .await
        .expect("multi turn ok");
    assert_eq!(out.steps_executed, 2);
    assert_eq!(out.tool_calls_executed, 2); // 2nd tc-write-1 was deduplicated by tool-idempotency.jsonl!
    assert_eq!(
        fs::read_to_string(tmp.path().join("hello.txt")).expect("read hello.txt"),
        "wave2-ok"
    );
    // Live journal entries must be persisted for ha-ui executing cards.
    let (mt_entries, _, _) = rt.store.read_journal_tail("mt-1", 40, 256 * 1024).expect("read mt-1 journal");
    let kinds: Vec<&str> = mt_entries.iter().map(|e| e.kind.as_str()).collect();
    assert!(kinds.contains(&"model.text"), "missing model.text in {kinds:?}");
    assert!(kinds.contains(&"tool.call"), "missing tool.call in {kinds:?}");
    assert!(kinds.contains(&"tool.result"), "missing tool.result in {kinds:?}");
    // Chat history must be written to flat legacy `chat/global_ceo.jsonl`, not task_id file.
    let chat_page = rt
        .store
        .read_chat_history_tail("global:ceo", "main", 20, None, None, 512 * 1024)
        .expect("read chat");
    assert!(!chat_page.messages.is_empty(), "expected user message in chat/global_ceo.jsonl");
    assert!(!tmp.path().join("chat").join("global_ceo").join("mt-1.jsonl").exists());

    // 2. Unified Scoped Board & Non-Blocking Ticket E2E
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let app = build_app_router(Arc::clone(&rt));
    let server = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("serve err: {}", err);
        }
    });
    let client = reqwest::Client::new();

    // Mention / screenshot / viewer token parsing
    let parsed_mentions = mini_skeleton::parse_board_mentions(
        "Hello @Explicit and `@ignored` and @w1\n```\n@also_ignored\n```\nCheck @proj-a:reviewer and @explicit",
    );
    assert_eq!(parsed_mentions, vec!["explicit", "w1", "proj-a:reviewer"]);
    let parsed_shots = mini_skeleton::parse_board_screenshots(
        "note\nScreenshot: shots/home.png | Main dashboard\n",
    );
    assert_eq!(parsed_shots.len(), 1);
    assert_eq!(parsed_shots[0]["path"], "shots/home.png");
    assert_eq!(
        mini_skeleton::viewer_mentions_from_agent_key(Some("demo:explicit")),
        Some(vec!["demo:explicit".to_string(), "explicit".to_string()])
    );

    // Post assign + silent progress note + done on project board
    let p1: Value = client
        .post(format!("http://{addr}/api/op/project/demo"))
        .json(&json!({
            "op": "project.swarm_post",
            "kind": "assign",
            "author": "demo:explicit",
            "body": "@w1 implement feature\nScreenshot: shots/a.png | before"
        }))
        .send()
        .await
        .expect("post assign")
        .json()
        .await
        .expect("json");
    assert_eq!(p1["ok"], true);

    let p2: Value = client
        .post(format!("http://{addr}/api/op/project/demo"))
        .json(&json!({
            "op": "project.swarm_post",
            "kind": "progress",
            "author": "demo:w1",
            "body": "working quietly"
        }))
        .send()
        .await
        .expect("post progress")
        .json()
        .await
        .expect("json");
    assert_eq!(p2["ok"], true);
    assert_eq!(p2["woken"], json!([])); // silent kind with no @mention

    // Filter assign_done & mentions_me
    let b_assign: Value = client
        .get(format!("http://{addr}/api/projects/demo/swarm-board?filter=assign_done&includeRoster=true"))
        .send()
        .await
        .expect("board assign_done")
        .json()
        .await
        .expect("json");
    assert_eq!(b_assign["ok"], true);
    assert_eq!(b_assign["messages"].as_array().expect("msgs").len(), 1);
    assert_eq!(b_assign["screenshots"].as_array().expect("shots").len(), 1);

    // Global scope stays isolated from project scope
    let b_global: Value = client
        .get(format!("http://{addr}/api/projects/demo/swarm-board?scope=global"))
        .send()
        .await
        .expect("board global")
        .json()
        .await
        .expect("json");
    assert_eq!(b_global["ok"], true);
    assert_eq!(b_global["messages"].as_array().expect("global msgs").len(), 0);

    // Non-blocking Bug -> Ticket dispatch -> Resolve -> automated @issuer return notice
    let bug: Value = client
        .post(format!("http://{addr}/api/bugs"))
        .json(&json!({ "bugId": "BUG-BT-1", "projectId": "demo", "title": "test bug" }))
        .send()
        .await
        .expect("create bug")
        .json()
        .await
        .expect("json");
    assert_eq!(bug["ok"], true);

    let disp: Value = client
        .post(format!("http://{addr}/api/op/bug/BUG-BT-1"))
        .json(&json!({
            "op": "bug.dispatch_ticket",
            "ticketId": "TKT-BT-1",
            "issuer": "demo:explicit",
            "assignee": "demo:w1"
        }))
        .send()
        .await
        .expect("dispatch ticket")
        .json()
        .await
        .expect("json");
    assert_eq!(disp["ok"], true);
    assert_eq!(disp["entity"]["ticketId"], "TKT-BT-1");

    let resolved: Value = client
        .post(format!("http://{addr}/api/op/ticket/TKT-BT-1"))
        .json(&json!({
            "op": "ticket.resolve",
            "actor": "demo:w1",
            "resolution": "fixed cleanly"
        }))
        .send()
        .await
        .expect("resolve ticket")
        .json()
        .await
        .expect("json");
    assert_eq!(resolved["ok"], true);
    assert_eq!(resolved["notifyIssuer"], true);
    assert!(resolved["entity"]["returnedToIssuerAt"].is_string());
    assert!(resolved["returnedBoardEntry"].is_object());

    // Verify mentions_me sees the auto-return notice for `demo:explicit`
    let b_mentions: Value = client
        .get(format!("http://{addr}/api/projects/demo/swarm-board?filter=mentions_me&agentKey=demo:explicit"))
        .send()
        .await
        .expect("board mentions_me")
        .json()
        .await
        .expect("json");
    assert_eq!(b_mentions["messages"].as_array().expect("mentions").len(), 1);

    // Verify `route_swarm_completion` routes worker -> live verifier
    let t_worker = rt
        .create_task("w".to_string(), "work".to_string(), Some("demo".to_string()), Some("demo:w1".to_string()))
        .expect("create worker task");
    let routed = mini_skeleton::route_swarm_completion(
        &rt,
        &t_worker,
        false,
        Some("demo:reviewer"),
        None,
        true,
        "ready for review",
    )
    .expect("route completion");
    assert_eq!(routed.action, "NotifyVerifierAndParkWorker");
    assert_eq!(routed.target_agent, "demo:reviewer");

    // Verify byte-capped SSE broadcaster evicts old frames while retaining >=1 newest frame
    let small_sse = mini_skeleton::SseBroadcaster::with_limits(100, 120);
    small_sse.publish("t", mini_config::EventScope::default(), &json!({ "pad": "aaaaaaaaaaaaaaaaaaaa" })).expect("p1");
    small_sse.publish("t", mini_config::EventScope::default(), &json!({ "pad": "bbbbbbbbbbbbbbbbbbbb" })).expect("p2");
    small_sse.publish("t", mini_config::EventScope::default(), &json!({ "pad": "cccccccccccccccccccc" })).expect("p3");
    assert!(matches!(small_sse.replay_since(0), mini_config::SseReplayOutcome::Gap(_)));
    assert!(small_sse.total_bytes() > 0);

    // 3. `/api/health` includes exact legacy parity fields (`engine: "rust"`, `bootReady`, `nodeId`)
    let health: Value = client
        .get(format!("http://{addr}/api/health"))
        .send()
        .await
        .expect("health")
        .json()
        .await
        .expect("json");
    assert_eq!(health["engine"], "rust");
    assert_eq!(health["bootReady"], true);
    assert!(health["nodeId"].is_string());

    // 4. `/api/state/snapshot?sinceVersion=N` returns `unchanged: true`
    let snap1: Value = client
        .get(format!("http://{addr}/api/state/snapshot"))
        .send()
        .await
        .expect("snap1")
        .json()
        .await
        .expect("json");
    let ver = snap1["tasksVersion"].as_u64().expect("tasksVersion");
    let snap2: Value = client
        .get(format!("http://{addr}/api/state/snapshot?sinceVersion={ver}"))
        .send()
        .await
        .expect("snap2")
        .json()
        .await
        .expect("json");
    assert_eq!(snap2["unchanged"], true);

    server.abort();
}
