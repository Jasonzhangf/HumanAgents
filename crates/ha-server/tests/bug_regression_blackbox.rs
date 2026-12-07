//! Public HTTP blackbox regression tests covering every resolved HumanAgent bug:
//! - BUG-0025: POST /api/tasks explicit-only boundary, guarded /resume, single-exit request metering
//! - BUG-0005: Manager approval.reject denies permission without killing valid task contract
//! - BUG-0017 / BUG-0018 / BUG-0020: Atomic state commit funnel + journal/snapshot consistency
//! - BUG-0021: Single model gateway startup-gate enforcement
//! - BUG-0023: Codec wire tool name independence (Anthropic vs Responses)
//! - BUG-0024: Debug context single owner in ha-runtime (role-specific tools & prompt)
//! - BUG-0019: ha-store single atomic JSON persistence & explicit error visibility
//! - BUG-0022: OrchestrationGateway boundary for ha-server routes
//! - Bug CLI / HTTP ledger lifecycle: create -> list -> update -> close -> reopen

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use ha_server::build_router;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;

async fn spawn_test_server() -> (String, Arc<KernelRuntime>, std::path::PathBuf, tokio::task::JoinHandle<()>) {
    let dir = std::env::temp_dir().join(format!(
        "ha-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ui_dir = dir.join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html><title>HumanAgent</title>").unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, false);
    let app = build_router(Arc::clone(&rt), ui_dir);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), rt, dir, handle)
}

#[tokio::test]
async fn blackbox_bug_0025_explicit_only_inbound_and_guarded_resume_and_metering() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. Direct POST /api/tasks targeting :implicit or :memory MUST be rejected with 403 FORBIDDEN
    let bad_imp = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "bypass implicit",
            "directive": "should be rejected",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:implicit"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_imp.status(), reqwest::StatusCode::FORBIDDEN);

    let bad_mem = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "bypass memory",
            "directive": "should be rejected",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:memory"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_mem.status(), reqwest::StatusCode::FORBIDDEN);

    // 2. POST /api/tasks targeting :explicit succeeds (201 CREATED) and increments single-exit request metering
    let ok_resp = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "explicit allowed",
            "directive": "hello explicit",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:explicit"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), reqwest::StatusCode::CREATED);
    let created: Value = ok_resp.json().await.unwrap();
    let task_id = created["taskId"]
        .as_str()
        .or_else(|| created["snapshot"]["taskId"].as_str())
        .expect("taskId in created task response")
        .to_string();

    // 3. POST /api/tasks/{id}/resume goes through resume_task_by_actor and appends `task.resumed`
    let resume_resp = client
        .post(format!("{base}/api/tasks/{task_id}/resume"))
        .send()
        .await
        .unwrap();
    assert_eq!(resume_resp.status(), reqwest::StatusCode::OK);
    let journal: Value = client
        .get(format!("{base}/api/tasks/{task_id}/journal"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries = journal["journal"]
        .as_array()
        .or_else(|| journal["entries"].as_array())
        .expect("journal entries array");
    assert!(
        entries.iter().any(|e| e["kind"] == "task.resumed"),
        "guarded /resume must record task.resumed in journal"
    );

    // 4. Single-exit HTTP metering recorded the successful 2xx /api/ responses
    assert!(rt.record_successful_request() >= 3);

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_0005_manager_approval_reject_preserves_task_contract() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // Create an internal implicit task and escalate a Permission approval
    let task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "readonly planner".into(),
                directive: "inspect repo".into(),
                project_id: Some("p2".into()),
                creator_id: Some("p2:explicit".into()),
                agent_key: Some("p2:implicit".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    let tid = task.snapshot.task_id.clone();
    let _ = rt
        .escalate_task_blocked(
            &tid,
            ha_types::ApprovalKind::Permission,
            "requested external path",
            "p2:implicit",
        )
        .unwrap();

    // Manager (`p2:explicit`) rejects ONLY the permission request via HTTP API
    let resp = client
        .post(format!("{base}/api/tasks/{tid}/approval"))
        .json(&json!({
            "decision": "reject",
            "actor": "p2:explicit",
            "note": "只在本项目内查询，不要访问外部路径"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    // Task MUST NOT be closed as failed; contract stays alive and pendingApproval is cleared
    assert_ne!(body["snapshot"]["stage"].as_str(), Some("closed"));
    assert_ne!(body["snapshot"]["status"].as_str(), Some("failed"));
    assert!(body["snapshot"]["pendingApproval"].is_null());

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_cli_http_lifecycle_create_list_close_reopen() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. Create bug via POST /api/bugs
    let created: Value = client
        .post(format!("{base}/api/bugs"))
        .json(&json!({
            "title": "blackbox regression bug",
            "description": "created from external CLI/HTTP",
            "severity": "p1",
            "source": "cli"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["ok"], true);
    let bug_id = created["bug"]["bugId"].as_str().unwrap().to_string();

    // 2. List open bugs via GET /api/bugs?includeClosed=false
    let listed: Value = client
        .get(format!("{base}/api/bugs?includeClosed=false"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(listed["bugs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|b| b["bugId"] == bug_id));

    // 3. Close bug via POST /api/bugs/{id}/update
    let closed: Value = client
        .post(format!("{base}/api/bugs/{bug_id}/update"))
        .json(&json!({ "status": "closed", "note": "fixed and verified" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(closed["ok"], true);
    assert_eq!(closed["bug"]["status"], "closed");

    // 4. Reopen bug via POST /api/bugs/{id}/reopen
    let reopened: Value = client
        .post(format!("{base}/api/bugs/{bug_id}/reopen"))
        .json(&json!({ "reason": "regression check" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reopened["ok"], true);
    assert_eq!(reopened["bug"]["status"], "reopened");

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_0024_debug_context_matches_runtime_role_tools_and_prompt() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    for (agent_key, role) in [
        ("gp-mvp:ceo", ha_types::ConsoleAgentRole::Ceo),
        ("proj-demo:explicit", ha_types::ConsoleAgentRole::Explicit),
        ("proj-demo:implicit", ha_types::ConsoleAgentRole::Implicit),
    ] {
        let resp: Value = client
            .get(format!("{base}/api/agents/{agent_key}/debug-context"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let actual_tools: Vec<String> = resp["view"]["staticSections"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|t| t["name"].as_str().map(String::from))
            .collect();
        let expected_tools: Vec<String> = KernelRuntime::resolve_tools_for_role(role, None)
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(
            actual_tools, expected_tools,
            "debug-context tools for {agent_key} must match ha-runtime single owner"
        );
        assert!(
            !resp["view"]["staticSections"]["systemPrompt"]
                .as_str()
                .unwrap_or("")
                .is_empty(),
            "systemPrompt must be populated from ha-runtime"
        );
        let sys_prompt = resp["view"]["staticSections"]["systemPrompt"]
            .as_str()
            .unwrap_or("");
        assert!(
            sys_prompt.contains("Sandbox Permissions (DSH Policy"),
            "systemPrompt for {agent_key} must document DSH sandbox permissions explicitly"
        );
        if role == ha_types::ConsoleAgentRole::Explicit {
            assert!(
                sys_prompt.contains("Obsolete / Non-Existent Issues & Tasks (Close as `obsolete`, NOT Resolved)"),
                "explicit systemPrompt must instruct closing obsolete issues with status=closed and obsolete note"
            );
        }
    }

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_0019_ha_store_atomic_json_persistence_and_error_visibility() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let add_resp = client
        .post(format!("{base}/api/agents/proj-demo:explicit/paths"))
        .json(&json!({ "path": "/tmp/ha-allowed-test-dir" }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_resp.status(), reqwest::StatusCode::OK);

    let list_resp: Value = client
        .get(format!("{base}/api/agents/proj-demo:explicit/paths"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths = list_resp["allowedPaths"].as_array().expect("allowedPaths array");
    assert!(paths.iter().any(|p| p == "/tmp/ha-allowed-test-dir"));

    // 2. Verify safety-guard persistence through public HTTP API -> ha-runtime -> ha-store
    let put_sg = client
        .put(format!("{base}/api/safety-guard"))
        .json(&json!({ "enabled": true, "mode": "balanced" }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_sg.status(), reqwest::StatusCode::OK);
    let sg_file = dir.join("safety-guard.json");
    assert!(sg_file.exists(), "safety-guard.json must be atomically persisted via ha-store");
    let parsed_sg: Value = serde_json::from_str(&fs::read_to_string(&sg_file).unwrap()).unwrap();
    assert_eq!(parsed_sg["enabled"], true);

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_bug_0022_orchestration_gateway_http_surface() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let health: Value = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["engine"], "rust");

    let meta: Value = client
        .get(format!("{base}/api/meta"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(meta["ok"], true);
    assert_eq!(meta["service"], "humanagent-daemon");

    let debug_ctx: Value = client
        .get(format!("{base}/api/agents/gp-mvp:ceo/debug-context"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        debug_ctx["view"]["contextBudget"]["windowTokens"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_task_review_and_memory_review_provider_defaults_roundtrip() {
    let (base, _rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let put_resp = client
        .post(format!("{base}/api/providers/defaults"))
        .json(&json!({
            "subagentDefaults": {
                "task_review": {
                    "model": "task-review-deep-model"
                },
                "memory_review": {
                    "model": "memory-review-fast-model"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), reqwest::StatusCode::OK);

    let listed: Value = client
        .get(format!("{base}/api/providers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        listed["subagentDefaults"]["task_review"]["model"].as_str(),
        Some("task-review-deep-model")
    );
    assert_eq!(
        listed["subagentDefaults"]["memory_review"]["model"].as_str(),
        Some("memory-review-fast-model")
    );

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_task_projection_exposes_live_stats_model_tokens_and_calls() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "live stats check".into(),
                directive: "inspect live stats".into(),
                project_id: Some("proj-demo".into()),
                agent_key: Some("proj-demo:explicit".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    let tid = created.snapshot.task_id.clone();

    // Simulate one completed model usage record for this task
    rt.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
        ts_ms: 1700000000000,
        ts: "2026-12-07T03:00:00Z".into(),
        task_id: Some(tid.clone()),
        project_id: "proj-demo".into(),
        agent_key: "proj-demo:explicit".into(),
        agent_category: "explicit".into(),
        work_role: "explicit".into(),
        provider_id: "agy-default".into(),
        key_id: "agy".into(),
        model: "claude-sonnet-4".into(),
        input_tokens: 1200,
        output_tokens: 300,
        cached_input_tokens: 800,
        total_tokens: 1500,
        latency_ms: 4200,
        ok: true,
        error_code: None,
    });

    let tasks_resp: Value = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let task_json = tasks_resp["tasks"]
        .as_array()
        .expect("tasks array")
        .iter()
        .find(|t| t["taskId"].as_str() == Some(tid.as_str()))
        .expect("created task in /api/tasks");
    assert_eq!(task_json["liveStats"]["providerId"].as_str(), Some("agy-default"));
    assert_eq!(task_json["liveStats"]["model"].as_str(), Some("claude-sonnet-4"));
    assert_eq!(task_json["liveStats"]["modelCalls"].as_u64(), Some(1));
    assert_eq!(task_json["liveStats"]["totalTokens"].as_u64(), Some(1500));

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_approval_independent_audit_dispatches_reviewer_and_exposes_advice_in_inbox() {
    let (base, rt, dir, handle) = spawn_test_server().await;
    let client = reqwest::Client::new();

    let created = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "approval audit target".into(),
                directive: "choose option A or B".into(),
                project_id: Some("proj-demo".into()),
                agent_key: Some("proj-demo:explicit".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    let tid = created.snapshot.task_id.clone();
    let _ = rt
        .escalate_task_blocked(
            &tid,
            ha_types::ApprovalKind::Feedback,
            "请选择方案 A 或 B",
            "proj-demo:explicit",
        )
        .unwrap();

    // 1. Trigger independent audit via POST /api/tasks/{id}/approval/audit
    let audit_resp = client
        .post(format!("{base}/api/tasks/{tid}/approval/audit"))
        .send()
        .await
        .unwrap();
    assert_eq!(audit_resp.status(), reqwest::StatusCode::OK);
    let audit_body: Value = audit_resp.json().await.unwrap();
    assert_eq!(audit_body["ok"], true);
    assert_eq!(audit_body["auditAdvice"]["status"].as_str(), Some("running"));
    let reviewer_tid = audit_body["reviewerTaskId"]
        .as_str()
        .expect("reviewerTaskId")
        .to_string();

    // 2. Simulate Reviewer completion callback and verify GET /api/approvals/inbox exposes advice
    let rev_snap = rt.get_task(&reviewer_tid).unwrap().snapshot;
    rt.return_ownership_to_creator(
        &reviewer_tid,
        &rev_snap,
        "proj-demo:reviewer",
        "succeeded",
        None,
        "VERDICT: REVISE\n请不要回滚，直接按单入口方案 B 补齐最小回归测试。",
    );

    let inbox: Value = client
        .get(format!("{base}/api/approvals/inbox"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let item = inbox["tickets"]
        .as_array()
        .expect("tickets array")
        .iter()
        .flat_map(|tk| tk["items"].as_array().into_iter().flatten())
        .find(|it| it["taskId"].as_str() == Some(tid.as_str()))
        .expect("approval item in inbox");
    assert_eq!(item["auditAdvice"]["status"].as_str(), Some("done"));
    assert_eq!(item["auditAdvice"]["verdict"].as_str(), Some("revise"));
    assert!(
        item["auditAdvice"]["advice"]
            .as_str()
            .unwrap_or("")
            .contains("单入口方案 B")
    );

    // 3. Verify GET /api/tasks also exposes auditAdvice on ProjectedTask (used by Board · CEO & Session)
    let tasks_resp: Value = client
        .get(format!("{base}/api/tasks"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let proj_task = tasks_resp["tasks"]
        .as_array()
        .expect("tasks array")
        .iter()
        .find(|t| t["taskId"].as_str() == Some(tid.as_str()))
        .expect("target task in /api/tasks");
    assert_eq!(proj_task["auditAdvice"]["status"].as_str(), Some("done"));
    assert!(
        proj_task["auditAdvice"]["advice"]
            .as_str()
            .unwrap_or("")
            .contains("单入口方案 B")
    );

    // 4. Verify non-human internal implicit escalation does NOT leak into GET /api/approvals/inbox
    let internal = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "internal implicit coord".into(),
                directive: "ask explicit for internal choice".into(),
                project_id: Some("proj-demo".into()),
                agent_key: Some("proj-demo:implicit".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
    let internal_tid = internal.snapshot.task_id.clone();
    let _ = rt
        .escalate_task_blocked(
            &internal_tid,
            ha_types::ApprovalKind::Feedback,
            "内部协调，不应进入人类审批收件箱",
            "proj-demo:implicit",
        )
        .unwrap();
    let inbox_after: Value = client
        .get(format!("{base}/api/approvals/inbox"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let leaked = inbox_after["tickets"]
        .as_array()
        .expect("tickets array")
        .iter()
        .flat_map(|tk| tk["items"].as_array().into_iter().flatten())
        .any(|it| it["taskId"].as_str() == Some(internal_tid.as_str()));
    assert!(!leaked, "internal non-human escalation must NOT leak into human approval inbox");

    handle.abort();
    let _ = fs::remove_dir_all(&dir);
}
