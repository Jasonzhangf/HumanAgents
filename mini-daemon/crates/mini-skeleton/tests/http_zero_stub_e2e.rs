//! End-to-end behavioral tests for zero-stub HTTP routes in `mini-skeleton`.

use mini_config::{
    AgentInboxMessage, BoardEntry, PendingAsk, TaskStatus, TicketRecord, TicketStatus,
};
use mini_skeleton::{build_app_router, MiniRuntime, MiniRuntimeConfig, ProviderMode};
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;

async fn spawn_test_server(tag: &str) -> (Arc<MiniRuntime>, String, PathBuf, tokio::task::JoinHandle<()>) {
    let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-daemon-skeleton-zerostub-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&root).expect("create test root");
    let cfg = MiniRuntimeConfig {
        data_root: root.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump: false,
    };
    let rt = MiniRuntime::boot(cfg).await.expect("boot runtime");
    let app = build_app_router(Arc::clone(&rt));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind port");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("test server error: {e}");
        }
    });
    (rt, format!("http://{addr}"), root, handle)
}

async fn teardown(rt: Arc<MiniRuntime>, handle: tokio::task::JoinHandle<()>, root: PathBuf) {
    handle.abort();
    rt.shutdown().await;
    if root.exists() {
        fs::remove_dir_all(&root).expect("cleanup test root");
    }
}

#[tokio::test]
async fn ota_release_artifacts_notify_pull_upgrade_and_updates_traversal() {
    let (rt, base, root, srv) = spawn_test_server("ota").await;
    let client = reqwest::Client::new();

    // No pending release -> honest 409 on upgrade, node upgrade, and upgrade-all.
    let r = client.post(format!("{base}/api/daemon/upgrade")).send().await.expect("upgrade");
    assert_eq!(r.status(), StatusCode::CONFLICT);
    let body: Value = r.json().await.expect("json");
    assert_eq!(body["error"], "NO_PENDING_RELEASE");

    let r = client.post(format!("{base}/api/nodes/local/upgrade")).send().await.expect("local upg");
    assert_eq!(r.status(), StatusCode::CONFLICT);

    let r = client.post(format!("{base}/api/nodes/missing-node/upgrade")).send().await.expect("missing node");
    assert_eq!(r.status(), StatusCode::NOT_FOUND);

    let r = client.post(format!("{base}/api/nodes/upgrade-all")).send().await.expect("upg all");
    assert_eq!(r.status(), StatusCode::CONFLICT);

    // Pull without notification -> 409.
    let r = client.post(format!("{base}/api/daemon/update/pull")).send().await.expect("pull empty");
    assert_eq!(r.status(), StatusCode::CONFLICT);

    // Notify with missing or traversal version -> 400.
    let r = client
        .post(format!("{base}/api/daemon/update/notify"))
        .json(&json!({}))
        .send()
        .await
        .expect("notify bad");
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let r = client
        .post(format!("{base}/api/daemon/update/notify"))
        .json(&json!({ "version": "../bad" }))
        .send()
        .await
        .expect("notify traversal");
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let r = client
        .post(format!("{base}/api/daemon/update/pull"))
        .json(&json!({ "version": "../bad" }))
        .send()
        .await
        .expect("pull traversal");
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let r = client
        .post(format!("{base}/api/daemon/upgrade"))
        .body("{bad")
        .send()
        .await
        .expect("upgrade bad json");
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // Notify with valid version, pull without artifact -> 404.
    let r = client
        .post(format!("{base}/api/daemon/update/notify"))
        .json(&json!({ "version": "0.9.9-test" }))
        .send()
        .await
        .expect("notify ok");
    assert_eq!(r.status(), StatusCode::OK);
    let r = client.post(format!("{base}/api/daemon/update/pull")).send().await.expect("pull no art");
    assert_eq!(r.status(), StatusCode::NOT_FOUND);

    // Reject path traversal & empty PUT.
    let r = client
        .put(format!("{base}/api/daemon/releases/artifacts/{}/{}?fileName=..%2Fbad", std::env::consts::OS, std::env::consts::ARCH))
        .body("bin")
        .send()
        .await
        .expect("put bad");
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    let r = client
        .put(format!("{base}/api/daemon/releases/artifacts/{}/{}", std::env::consts::OS, std::env::consts::ARCH))
        .body("")
        .send()
        .await
        .expect("put empty");
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);

    // Store real artifact, list, download, pull, upgrade (202), and confirm (200).
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let payload = b"REAL-RELEASE-BINARY-BYTES";
    let r = client
        .put(format!("{base}/api/daemon/releases/artifacts/{os}/{arch}"))
        .body(payload.to_vec())
        .send()
        .await
        .expect("put ok");
    assert_eq!(r.status(), StatusCode::OK);

    let list: Value = client
        .get(format!("{base}/api/daemon/releases/artifacts"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    assert_eq!(list["artifacts"].as_array().map(Vec::len), Some(1));
    assert_eq!(list["artifacts"][0]["sizeBytes"], payload.len());

    let dl = client
        .get(format!("{base}/api/daemon/releases/download/{os}/{arch}"))
        .send()
        .await
        .expect("dl");
    assert_eq!(dl.status(), StatusCode::OK);
    assert_eq!(dl.bytes().await.expect("bytes").as_ref(), payload);

    let pull = client.post(format!("{base}/api/daemon/update/pull")).send().await.expect("pull ok");
    assert_eq!(pull.status(), StatusCode::OK);
    let pull_json: Value = pull.json().await.expect("json");
    assert_eq!(pull_json["ota"]["pendingVersion"], "0.9.9-test");

    let upg = client.post(format!("{base}/api/daemon/upgrade")).send().await.expect("upg 202");
    assert_eq!(upg.status(), StatusCode::ACCEPTED);
    let upg_json: Value = upg.json().await.expect("json");
    assert_eq!(upg_json["status"], "pending_drain");

    let confirm = client
        .post(format!("{base}/api/daemon/upgrade"))
        .json(&json!({ "confirm": true }))
        .send()
        .await
        .expect("confirm");
    assert_eq!(confirm.status(), StatusCode::OK);
    let confirm_json: Value = confirm.json().await.expect("json");
    assert_eq!(confirm_json["status"], "confirmed");
    assert_eq!(confirm_json["activeVersion"], "0.9.9-test");

    // `/updates/{file}` real download, missing (404), traversal (400).
    let updates_dir = root.join("updates");
    fs::create_dir_all(&updates_dir).expect("mkdir updates");
    fs::write(updates_dir.join("app.txt"), "update-payload").expect("write update");
    let u_ok = client.get(format!("{base}/updates/app.txt")).send().await.expect("u ok");
    assert_eq!(u_ok.status(), StatusCode::OK);
    assert_eq!(u_ok.text().await.expect("text"), "update-payload");
    assert_eq!(
        client.get(format!("{base}/updates/missing.txt")).send().await.expect("u 404").status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client.get(format!("{base}/updates/..%2Fsecret")).send().await.expect("u bad").status(),
        StatusCode::BAD_REQUEST
    );

    teardown(rt, srv, root).await;
}

#[tokio::test]
async fn agent_state_returns_real_approvals_inbox_tickets_board_sandbox_and_completed_flag() {
    let (rt, base, root, srv) = spawn_test_server("agent-state").await;
    let client = reqwest::Client::new();
    let agent = "proj-z:explicit";

    rt.store
        .save_runtime_settings(&json!({ "sandboxMode": "turbo" }))
        .expect("save settings");

    // One waiting approval task + two completed tasks.
    let mut ask_task = rt
        .create_task("Need approval".into(), "approve?".into(), Some("proj-z".into()), Some(agent.into()))
        .expect("create ask");
    ask_task.status = TaskStatus::Waiting;
    ask_task.pending_ask = Some(PendingAsk {
        question: "Proceed?".into(),
        options: Vec::new(),
        asked_by: None,
        multi_select: false,
        extra: BTreeMap::new(),
    });
    rt.store.update_task_in_memory(ask_task.clone());

    for i in 1..=2 {
        let mut done = rt
            .create_task(format!("Done {i}"), "ok".into(), Some("proj-z".into()), Some(agent.into()))
            .expect("create done");
        done.status = TaskStatus::Succeeded;
        rt.store.update_task_in_memory(done);
    }

    rt.store
        .save_agent_inbox(&[AgentInboxMessage {
            item_id: "inb-1".into(),
            to_agent_key: agent.into(),
            from_agent_key: "global:ceo".into(),
            project_id: Some("proj-z".into()),
            subject: Some("Ping".into()),
            body: "Check status".into(),
            status: "unread".into(),
            created_at: "2027-01-01T00:00:00Z".into(),
            delivered_at: None,
            extra: BTreeMap::new(),
        }])
        .expect("save inbox");

    for i in 1..=2 {
        rt.store
            .upsert_ticket(&TicketRecord {
                ticket_id: format!("tk-{i}"),
                parent_ticket_id: None,
                project_id: "proj-z".into(),
                kind: "collab".into(),
                title: format!("Ticket {i}"),
                description: "desc".into(),
                status: TicketStatus::Open,
                assignee_agent_key: agent.into(),
                from_agent_key: "global:ceo".into(),
                issuer: None,
                assignee: None,
                ticket_kind: None,
                linked_task_id: None,
                bug_ids: Vec::new(),
                linked_bug_ids: Vec::new(),
                review_receipt_id: None,
                review_receipts: Vec::new(),
                advisory: None,
                resolution: None,
                returned_to_issuer_at: None,
                created_at: format!("2027-01-01T00:00:0{i}Z"),
                updated_at: format!("2027-01-01T00:00:0{i}Z"),
                extra: BTreeMap::new(),
            })
            .expect("upsert ticket");
    }

    rt.store
        .append_scoped_board_entry(
            "project:proj-z",
            BoardEntry {
                entry_id: "b-1".into(),
                scope: "project:proj-z".into(),
                root_task_id: "proj-z".into(),
                author_agent_key: agent.into(),
                kind: "status".into(),
                body: "Board entry".into(),
                created_at: "2027-01-01T00:00:05Z".into(),
                ..BoardEntry::default()
            },
        )
        .expect("append board");

    let body: Value = client
        .get(format!("{base}/api/agents/{agent}/state?completedLimit=1&ticketsLimit=1&ticketsOffset=0"))
        .send()
        .await
        .expect("get agent state")
        .json()
        .await
        .expect("json");
    assert_eq!(body["ok"], true);
    assert_eq!(body["sandboxMode"], "turbo");
    assert_eq!(body["hasMoreCompleted"], true);
    assert_eq!(body["completedTotal"], 2);
    assert_eq!(body["approvals"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["approvals"][0]["taskId"], ask_task.task_id);
    assert_eq!(body["inbox"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["inbox"][0]["itemId"], "inb-1");
    assert_eq!(body["tickets"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["ticketsHasMore"], true);
    assert_eq!(body["ticketsTotal"], 2);
    assert_eq!(body["board"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["board"][0]["entryId"], "b-1");

    let slim: Value = client
        .get(format!("{base}/api/agents/{agent}/state?completedLimit=0&includeInbox=false&includeTickets=false&includeBoard=false&includeScope=false"))
        .send()
        .await
        .expect("get slim agent state")
        .json()
        .await
        .expect("slim json");
    assert_eq!(slim["ok"], true);
    assert_eq!(slim["sandboxMode"], "turbo");
    assert_eq!(slim["completedTotal"], 2);
    assert_eq!(slim["approvals"].as_array().map(Vec::len), Some(1));
    assert_eq!(slim["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(slim["inbox"].as_array().map(Vec::len), Some(0));
    assert_eq!(slim["tickets"].as_array().map(Vec::len), Some(0));
    assert_eq!(slim["ticketsHasMore"], false);
    assert_eq!(slim["board"].as_array().map(Vec::len), Some(0));
    assert_eq!(slim["allowedPaths"].as_array().map(Vec::len), Some(0));

    teardown(rt, srv, root).await;
}

#[tokio::test]
async fn mcp_subscriptions_crud_and_cua_routes_and_safety_guard_and_query_501() {
    let (rt, base, root, srv) = spawn_test_server("mcp-cua-guard").await;
    let client = reqwest::Client::new();

    // MCP subscriptions full lifecycle.
    let create = client
        .post(format!("{base}/api/mcp/event-subscriptions"))
        .json(&json!({ "server": "gh", "eventName": "pr.opened", "projectId": "p1" }))
        .send()
        .await
        .expect("create sub");
    assert_eq!(create.status(), StatusCode::CREATED);
    let created_json: Value = create.json().await.expect("json");
    let sub_id = created_json["subscriptionId"].as_str().expect("sub_id").to_string();
    assert_eq!(created_json["subscription"]["status"], "active");

    let pause: Value = client
        .post(format!("{base}/api/mcp/event-subscriptions/{sub_id}/pause"))
        .send()
        .await
        .expect("pause")
        .json()
        .await
        .expect("json");
    assert_eq!(pause["status"], "paused");

    let resume: Value = client
        .post(format!("{base}/api/mcp/event-subscriptions/{sub_id}/resume"))
        .send()
        .await
        .expect("resume")
        .json()
        .await
        .expect("json");
    assert_eq!(resume["status"], "active");

    let listed: Value = client
        .get(format!("{base}/api/mcp/event-subscriptions"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    assert_eq!(listed["subscriptions"].as_array().map(Vec::len), Some(1));

    let del = client
        .delete(format!("{base}/api/mcp/event-subscriptions/{sub_id}"))
        .send()
        .await
        .expect("delete");
    assert_eq!(del.status(), StatusCode::OK);
    let del_missing = client
        .delete(format!("{base}/api/mcp/event-subscriptions/{sub_id}"))
        .send()
        .await
        .expect("delete missing");
    assert_eq!(del_missing.status(), StatusCode::NOT_FOUND);

    // Without plugin-cua loaded, vscreen & android return honest 503 PLUGIN_UNAVAILABLE.
    let vs = client
        .post(format!("{base}/api/vscreen/observe"))
        .json(&json!({}))
        .send()
        .await
        .expect("vscreen");
    assert_eq!(vs.status(), StatusCode::SERVICE_UNAVAILABLE);
    let vs_json: Value = vs.json().await.expect("json");
    assert_eq!(vs_json["error"], "PLUGIN_UNAVAILABLE");

    let and = client
        .get(format!("{base}/api/android/sandbox/status"))
        .send()
        .await
        .expect("android");
    assert_eq!(and.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Safety guard GET/PUT persistence & host redline invariant.
    let sg_init: Value = client
        .get(format!("{base}/api/safety-guard"))
        .send()
        .await
        .expect("sg get")
        .json()
        .await
        .expect("json");
    assert_eq!(sg_init["hostRedlineEnforced"], true);

    for bad_patch in [
        json!({ "mode": "off" }),
        json!({ "mode": "OFF" }),
        json!({ "mode": "Disabled" }),
        json!({ "enabled": false }),
        json!({ "hostRedlineEnforced": false }),
    ] {
        let sg_bad = client
            .put(format!("{base}/api/safety-guard"))
            .json(&bad_patch)
            .send()
            .await
            .expect("sg bad");
        assert_eq!(sg_bad.status(), StatusCode::BAD_REQUEST, "expected 400 for {bad_patch}");
    }

    let sg_ok: Value = client
        .put(format!("{base}/api/safety-guard"))
        .json(&json!({ "mode": "strict", "notes": "custom policy" }))
        .send()
        .await
        .expect("sg ok")
        .json()
        .await
        .expect("json");
    assert_eq!(sg_ok["mode"], "strict");
    assert_eq!(sg_ok["hostRedlineEnforced"], true);
    let sg_read: Value = client
        .get(format!("{base}/api/safety-guard"))
        .send()
        .await
        .expect("sg read")
        .json()
        .await
        .expect("json");
    assert_eq!(sg_read["mode"], "strict");
    assert_eq!(sg_read["notes"], "custom policy");

    // Newly wired `tech_master_evolution.*` queries return real data.
    let evo_st = client
        .get(format!("{base}/api/query/tech_master_evolution/status"))
        .send()
        .await
        .expect("evo status");
    assert_eq!(evo_st.status(), StatusCode::OK);
    let evo_hist = client
        .get(format!("{base}/api/query/tech_master_evolution/history"))
        .send()
        .await
        .expect("evo hist");
    assert_eq!(evo_hist.status(), StatusCode::OK);

    teardown(rt, srv, root).await;
}

#[tokio::test]
async fn stats_metrics_providers_cluster_backfill_and_chat_history_pagination() {
    let (rt, base, root, srv) = spawn_test_server("metrics-chat").await;
    let client = reqwest::Client::new();

    // Task with liveStats + journal entries for stats_usage & checkpoint_backfill.
    let mut t = rt
        .create_task("Stats".into(), "run".into(), Some("p1".into()), Some("p1:explicit".into()))
        .expect("create task");
    t.extra.insert(
        "liveStats".into(),
        json!({ "modelCalls": 3, "toolCalls": 4, "inputTokens": 100, "outputTokens": 50, "cachedInputTokens": 20 }),
    );
    rt.store.update_task_in_memory(t.clone());
    rt.store
        .append_journal_entry(&t.task_id, "turn.start", BTreeMap::new())
        .expect("journal");

    let stats: Value = client
        .get(format!("{base}/api/stats/usage"))
        .send()
        .await
        .expect("stats")
        .json()
        .await
        .expect("json");
    assert_eq!(stats["modelCalls"], 3);
    assert_eq!(stats["toolCalls"], 4);
    assert_eq!(stats["inputTokens"], 100);
    assert_eq!(stats["outputTokens"], 50);
    assert_eq!(stats["totalTokens"], 150);

    let metrics: Value = client
        .get(format!("{base}/api/system/metrics"))
        .send()
        .await
        .expect("metrics")
        .json()
        .await
        .expect("json");
    assert_eq!(metrics["taskCounts"]["queued"], 1);
    assert!(metrics["cpuCores"].as_u64().unwrap_or(0) >= 1);

    let nodes_m: Value = client
        .get(format!("{base}/api/nodes/metrics"))
        .send()
        .await
        .expect("nodes metrics")
        .json()
        .await
        .expect("json");
    assert_eq!(nodes_m["nodes"].as_array().map(Vec::len), Some(1));
    assert_eq!(nodes_m["nodes"][0]["local"], true);

    // Cluster envelope & provider-error validation + persistence.
    assert_eq!(
        client.post(format!("{base}/api/cluster/envelope")).json(&json!({})).send().await.expect("env bad").status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .post(format!("{base}/api/cluster/envelope"))
            .json(&json!({ "kind": "heartbeat", "from": "node-b" }))
            .send()
            .await
            .expect("env ok")
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .post(format!("{base}/api/cluster/provider-error"))
            .json(&json!({}))
            .send()
            .await
            .expect("pe bad")
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        client
            .post(format!("{base}/api/cluster/provider-error"))
            .json(&json!({ "provider": "rcc", "error": "rate_limit" }))
            .send()
            .await
            .expect("pe ok")
            .status(),
        StatusCode::OK
    );
    let ph: Value = client
        .get(format!("{base}/api/providers/health"))
        .send()
        .await
        .expect("ph")
        .json()
        .await
        .expect("json");
    assert_eq!(ph["recordedErrorCount"], 1);

    // Checkpoint backfill creates checkpoint on first run and skips on second run.
    let bf1: Value = client
        .post(format!("{base}/api/checkpoints/backfill-three-tier"))
        .send()
        .await
        .expect("bf1")
        .json()
        .await
        .expect("json");
    assert_eq!(bf1["backfilled"], 1);
    let bf2: Value = client
        .post(format!("{base}/api/checkpoints/backfill-three-tier"))
        .send()
        .await
        .expect("bf2")
        .json()
        .await
        .expect("json");
    assert_eq!(bf2["backfilled"], 0);
    assert_eq!(bf2["skippedExisting"], 1);

    // `/api/chat/history` pagination contract for Harmony UI.
    for i in 1..=5 {
        rt.store
            .append_chat_message_envelope("p1:explicit", "main", "user", &format!("msg-{i}"), None)
            .expect("append chat");
    }
    let page1: Value = client
        .get(format!("{base}/api/chat/history?agentKey=p1:explicit&sessionId=main&limit=2&includeTasks=false"))
        .send()
        .await
        .expect("page1")
        .json()
        .await
        .expect("json");
    assert_eq!(page1["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(page1["oldestSeq"], 4);
    assert_eq!(page1["latestSeq"], 5);
    assert_eq!(page1["hasMoreBefore"], true);
    assert_eq!(page1["incremental"], false);
    assert_eq!(page1["tasks"].as_array().map(Vec::len), Some(0));

    let page_before: Value = client
        .get(format!("{base}/api/chat/history?agentKey=p1:explicit&sessionId=main&limit=2&beforeSeq=4"))
        .send()
        .await
        .expect("before")
        .json()
        .await
        .expect("json");
    assert_eq!(page_before["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(page_before["oldestSeq"], 2);
    assert_eq!(page_before["hasMoreBefore"], true);
    assert_eq!(page_before["tasks"].as_array().map(Vec::len), Some(0));

    let page_since: Value = client
        .get(format!("{base}/api/chat/history?agentKey=p1:explicit&sessionId=main&sinceSeq=3&activeTasksOnly=true&taskLimit=1"))
        .send()
        .await
        .expect("since")
        .json()
        .await
        .expect("json");
    assert_eq!(page_since["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(page_since["incremental"], true);
    assert_eq!(page_since["hasMoreBefore"], false);
    assert_eq!(page_since["tasks"].as_array().map(Vec::len), Some(1));

    teardown(rt, srv, root).await;
}
