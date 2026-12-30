//! HTTP blackbox tests for multi-session & CEO main/sub-session architecture.
//! Bug: BUG-2026-1221-MULTI-SESSION-AND-CEO-SUBSESSIONS

use ha_config::{install_builtin_skills, resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, PathBuf, tokio::task::JoinHandle<()>) {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from(ha_types::test_tmp_root())
    } else {
        std::env::temp_dir().join("humanagent")
    };
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join(format!("ha-multi-session-bb-{}", uuid::Uuid::new_v4().simple()));
    let ui_dir = dir.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();
    install_builtin_skills(&dir);

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        Some(ui_dir),
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app).await {
            eprintln!("test server error: {err}");
        }
    });
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn ceo_keeps_unique_main_and_rejects_side_subsessions() {
    let (base, _rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let r1: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({ "agentKey": "global:ceo", "input": "主规划第一条消息" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r1["sessionId"].as_str(), Some("main"));

    // `/side` stays retired for interactive roles.
    let side_res: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({ "agentKey": "global:ceo", "input": "/side 专项子规划" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(side_res["decision"]["sessionId"].as_str(), Some("sess-"));
    let side_txt = serde_json::to_string(&side_res).unwrap();
    assert!(
        side_txt.contains("唯一活跃") || side_txt.contains("旁路子会话"),
        "unexpected /side response: {side_res}"
    );

    // CEO main is now archivable (because `/new` can create a fresh real session).
    let arch_main = client
        .post(format!("{base}/api/op/agent/global:ceo"))
        .json(&json!({ "op": "session_archive", "sessionId": "main" }))
        .send()
        .await
        .unwrap();
    assert!(arch_main.status().is_success(), "archiving CEO main must succeed");

    // `/new` creates a real fresh sess-* id + journal, and the archived old main can be
    // permanently deleted without poisoning active routing.
    let ceo_new: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({ "agentKey": "global:ceo", "input": "/new" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ceo_new["decision"]["command"].as_str(), Some("new"));
    let new_sid = ceo_new["sessionId"]
        .as_str()
        .expect("new session id")
        .to_string();
    assert!(new_sid.starts_with("sess-"), "expected real sess-* id: {ceo_new}");
    assert_ne!(new_sid, "main");

    let del_main = client
        .post(format!("{base}/api/op/agent/global:ceo"))
        .json(&json!({ "op": "session_delete", "sessionId": "main" }))
        .send()
        .await
        .unwrap();
    assert!(del_main.status().is_success(), "deleting archived old main must succeed");

    let list_after_new: Value = client
        .get(format!("{base}/api/query/agent/sessions?agentKey=global:ceo"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sessions = list_after_new["sessions"].as_array().unwrap();
    assert!(
        sessions.iter().any(|s| s["sessionId"] == json!(new_sid)),
        "fresh session must be listed: {list_after_new}"
    );
    assert!(
        sessions.iter().all(|s| s["sessionId"] != json!("main")),
        "deleted old main must not remain listed: {list_after_new}"
    );

    srv.abort();
    std::fs::remove_dir_all(&dir).expect("remove test data dir");
}

#[tokio::test]
async fn explicit_and_tech_master_reject_side_creation_and_new_resets_main() {
    let (base, _rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    for agent_key in ["proj-ms:explicit", "proj-ms:tech_master"] {
        let m1: Value = client
            .post(format!("{base}/api/chat"))
            .json(&json!({ "agentKey": agent_key, "input": "旧主会话内容" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(m1["sessionId"].as_str(), Some("main"));

        let side_res: Value = client
            .post(format!("{base}/api/chat"))
            .json(&json!({ "agentKey": agent_key, "input": "/side 旁路子会话" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let side_txt = serde_json::to_string(&side_res).unwrap();
        assert!(
            side_txt.contains("唯一活跃") || side_txt.contains("旁路子会话"),
            "unexpected /side response for {agent_key}: {side_res}"
        );

        // Direct session_create now creates a real fresh sess-* active session + journal.
        let create_res = client
            .post(format!("{base}/api/op/agent/{agent_key}"))
            .json(&json!({ "op": "session_create", "title": "独立新会话" }))
            .send()
            .await
            .unwrap();
        assert!(
            create_res.status().is_success(),
            "session_create must succeed for {agent_key}"
        );
        let create_json: Value = create_res.json().await.unwrap();
        let created_sid = create_json["sessionId"]
            .as_str()
            .or_else(|| create_json["session"]["sessionId"].as_str())
            .expect("session_create must return real sessionId")
            .to_string();
        assert!(created_sid.starts_with("sess-"), "unexpected session_create: {create_json}");

        let stale_msg: Value = client
            .post(format!("{base}/api/chat"))
            .json(&json!({ "agentKey": agent_key, "sessionId": "sess-legacy-stale", "input": "旧客户端消息" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(stale_msg["sessionId"].as_str(), Some(created_sid.as_str()));

        let hist: Value = client
            .get(format!("{base}/api/chat/history?agentKey={agent_key}&sessionId={created_sid}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            hist["messages"].to_string().contains("旧客户端消息"),
            "stale client message must land in active session: {hist}"
        );

        // `/new` from a stale side sessionId allocates another real session and archives
        // the previous active session.
        let new_res: Value = client
            .post(format!("{base}/api/chat"))
            .json(&json!({ "agentKey": agent_key, "sessionId": "sess-legacy-stale", "input": "/new" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(new_res["decision"]["command"].as_str(), Some("new"));
        let next_sid = new_res["sessionId"]
            .as_str()
            .expect("new session id")
            .to_string();
        assert!(next_sid.starts_with("sess-"), "unexpected /new response: {new_res}");
        assert_ne!(next_sid, created_sid);

        let sessions_res: Value = client
            .get(format!("{base}/api/query/agent/sessions?agentKey={agent_key}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let sessions = sessions_res["sessions"].as_array().expect("sessions");
        let active = sessions
            .iter()
            .find(|s| s["sessionId"] == json!(next_sid))
            .expect("new active session listed");
        assert_eq!(active["acceptsExternalIngress"], json!(true));
        let previous = sessions
            .iter()
            .find(|s| s["sessionId"] == json!(created_sid));
        if let Some(prev) = previous {
            assert_ne!(prev["acceptsExternalIngress"], json!(true));
            assert_ne!(prev["archived"], json!(false));
        }
    }

    srv.abort();
    std::fs::remove_dir_all(&dir).expect("remove test data dir");
}

#[tokio::test]
async fn legacy_chat_journal_hydrates_as_unique_main_and_stale_session_messages_route_main() {
    let (base, _rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let legacy_path = dir.join("chat").join("proj-leg_explicit.jsonl");
    if let Some(parent) = legacy_path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let line = json!({
        "seq": 1,
        "ts": "2026-12-20T10:00:00Z",
        "kind": "chat.message",
        "data": { "role": "user", "content": "历史遗留消息" }
    });
    std::fs::write(&legacy_path, format!("{line}\n")).unwrap();

    let hist: Value = client
        .get(format!("{base}/api/chat/history?agentKey=proj-leg:explicit"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hist["sessionId"].as_str(), Some("main"));
    assert!(hist["messages"].to_string().contains("历史遗留消息"));
    let sessions = hist["sessions"].as_array().expect("sessions array");
    assert!(sessions.iter().any(|s| s["sessionId"] == "main" && s["isMain"] == true));

    let routed: Value = client
        .post(format!("{base}/api/chat"))
        .json(&json!({ "agentKey": "proj-leg:explicit", "sessionId": "tkt-legacy-sub", "input": "旧子会话里的指令" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(routed["sessionId"].as_str(), Some("main"));

    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let main_hist: Value = client
        .get(format!("{base}/api/chat/history?agentKey=proj-leg:explicit&sessionId=main"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(main_hist["messages"].to_string().contains("旧子会话里的指令"));

    srv.abort();
    std::fs::remove_dir_all(&dir).expect("remove test data dir");
}

#[tokio::test]
async fn bulk_agent_sessions_endpoint_returns_self_source_tech_master_and_hides_retired() {
    let (base, rt, dir, srv) = spawn_test_server().await;
    let client = reqwest::Client::new();
    let repo_a = dir.join("self-repo");
    let repo_b = dir.join("other-repo");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    let ws_a = rt.create_workspace_with_machine("SelfRepo", &repo_a.display().to_string(), None, None);
    let ws_b = rt.create_workspace_with_machine("OtherRepo", &repo_b.display().to_string(), None, None);
    let pid_a = ws_a.projects[0].id.clone();
    let pid_b = ws_b.projects[0].id.clone();
    rt.set_self_source_repo_path(Some(&repo_a.display().to_string()))
        .unwrap();

    let tm_a = format!("{pid_a}:tech_master");
    let tm_b = format!("{pid_b}:tech_master");
    rt.select_chat_session(&tm_a, "main").unwrap();
    rt.select_chat_session(&tm_b, "main").unwrap();

    let bulk: Value = client
        .get(format!("{base}/api/query/agent/sessions?limit=30&includeArchived=true"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let by_agent = bulk["byAgent"].as_object().expect("byAgent object");
    assert!(
        by_agent.contains_key(&tm_a),
        "expected {tm_a} in bulk agent/sessions: {bulk}"
    );
    assert!(
        by_agent[&tm_a]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["sessionId"].as_str() == Some("main")),
        "expected main in {tm_a} list: {bulk}"
    );
    assert!(
        !by_agent.contains_key(&tm_b),
        "retired non-self-source {tm_b} must stay filtered out: {bulk}"
    );

    srv.abort();
    std::fs::remove_dir_all(&dir).expect("remove test data dir");
}
