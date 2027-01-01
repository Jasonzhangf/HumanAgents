//! Plugin, Sidecar, binary smoke, and Wave 2 multi-turn E2E tests for `mini-skeleton`.

mod common;

use common::TempRoot;
use mini_skeleton::dag_executor::{ProviderMode, TurnRequest};
use mini_skeleton::http::build_app_router;
use mini_skeleton::runtime::{MiniRuntime, MiniRuntimeConfig};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::time::{sleep, Duration};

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
        })
        .await
        .expect("multi turn ok");
    assert_eq!(out.steps_executed, 2);
    assert_eq!(out.tool_calls_executed, 2); // 2nd tc-write-1 was deduplicated by tool-idempotency.jsonl!
    assert_eq!(
        fs::read_to_string(tmp.path().join("hello.txt")).expect("read hello.txt"),
        "wave2-ok"
    );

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
