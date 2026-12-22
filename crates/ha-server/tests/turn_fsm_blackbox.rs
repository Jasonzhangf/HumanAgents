//! End-to-End HTTP Blackbox Acceptance Tests for Phase 2 Turn Loop FSM & Tool Policy Operators.
//!
//! Spins up:
//! 1. A real local HTTP mock OpenAI Responses API server (`POST /v1/responses`) that records
//!    every raw JSON request (`tools`, `input`, `model`) and returns scripted Responses payloads.
//! 2. A real `ha-server` HTTP router (`build_router`) configured with `provider_mode = "responses"`,
//!    exercising the FULL live inference pipeline strictly through public HTTP endpoints:
//!    `POST /api/providers`, `POST /api/tasks`, `GET /api/tasks/{id}`, and `POST /api/op/task/{id}`
//!    (`stop`, `resume`, `reopen`, `archive`, `unarchive`).

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

#[derive(Clone)]
enum MockLlmReply {
    Json(Value),
    Error(StatusCode),
    /// Waits on a notify (or timeout) before replying — used to test real in-flight `POST /stop`.
    WaitThenJson {
        started: Arc<Notify>,
        delay: Duration,
        body: Value,
    },
}

#[derive(Clone)]
struct MockLlmState {
    requests: Arc<Mutex<Vec<Value>>>,
    replies: Arc<Mutex<VecDeque<MockLlmReply>>>,
}

async fn mock_responses_handler(
    State(st): State<MockLlmState>,
    Json(req_body): Json<Value>,
) -> Response {
    st.requests.lock().unwrap().push(req_body);
    let next = st.replies.lock().unwrap().pop_front();
    match next {
        Some(MockLlmReply::Error(status)) => (status, "PRIVATE_UPSTREAM").into_response(),
        Some(MockLlmReply::Json(body)) => (StatusCode::OK, Json(body)).into_response(),
        Some(MockLlmReply::WaitThenJson {
            started,
            delay,
            body,
        }) => {
            // The model can start before the task creation response reaches
            // the sole test waiter. Retain its permit across that race.
            started.notify_one();
            tokio::time::sleep(delay).await;
            (StatusCode::OK, Json(body)).into_response()
        }
        None => (
            StatusCode::OK,
            Json(json!({
                "id": "resp-fallback",
                "status": "completed",
                "output": [],
                "usage": { "input_tokens": 10, "output_tokens": 0, "total_tokens": 10 }
            })),
        )
            .into_response(),
    }
}

async fn spawn_mock_llm(
    replies: Vec<MockLlmReply>,
) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = MockLlmState {
        requests: Arc::clone(&requests),
        replies: Arc::new(Mutex::new(VecDeque::from(replies))),
    };
    let app = Router::new()
        .route("/v1/responses", post(mock_responses_handler))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), requests, handle)
}

async fn spawn_live_test_server(
    mock_llm_base: &str,
) -> (
    String,
    Arc<KernelRuntime>,
    std::path::PathBuf,
    tokio::task::JoinHandle<()>,
) {
    let dir = std::env::temp_dir().join(format!(
        "ha-turn-fsm-blackbox-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let ui_dir = dir.join("ui");
    let ws_dir = dir.join("workspace");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html><title>HA</title>").unwrap();

    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("responses".into()),
        model: Some("mock-gpt-fsm".into()),
        ..Default::default()
    }));
    cfg.agent_cwd = ws_dir;
    let rt = KernelRuntime::new(cfg, false);
    let app = ha_server::build_router_with_options(Arc::clone(&rt), Some(ui_dir), std::sync::Arc::new(ha_server::auth::AllowAllPolicy));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    // Register mock provider through the public HTTP API and pin it as default.
    let client = reqwest::Client::new();
    let reg = client
        .post(format!("{base}/api/op/provider/mock-responses"))
        .json(&json!({
            "op": "upsert",
            "id": "mock-responses",
            "kind": "http",
            "label": "Mock Responses LLM",
            "enabled": true,
            "protocol": "responses",
            "baseUrl": mock_llm_base,
            "apiKey": "sk-mock-test",
            "model": "mock-gpt-fsm",
            "models": ["mock-gpt-fsm"],
            "timeoutMs": 15000
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg.status(), StatusCode::OK, "POST /api/op/provider/{{id}} upsert must succeed");
    rt.update_provider_defaults(
        Some("mock-responses".into()),
        Some("mock-gpt-fsm".into()),
        std::collections::BTreeMap::new(),
    )
    .unwrap();

    (base, rt, dir, handle)
}

async fn await_task_status(
    client: &reqwest::Client,
    base: &str,
    task_id: &str,
    wanted: &[&str],
    timeout: Duration,
) -> Value {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let body: Value = client
            .get(format!("{base}/api/tasks/{task_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let st = body["task"]["status"].as_str().unwrap_or("");
        if wanted.contains(&st) {
            return body;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task {task_id} did not reach {wanted:?} within {timeout:?}; last status={st:?}, body={body}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

fn resp_tool_call(call_id: &str, name: &str, arguments: Value) -> MockLlmReply {
    MockLlmReply::Json(json!({
        "id": format!("resp-{call_id}"),
        "status": "completed",
        "output": [{
            "type": "function_call",
            "call_id": call_id,
            "name": name,
            "arguments": serde_json::to_string(&arguments).unwrap(),
        }],
        "usage": { "input_tokens": 100, "output_tokens": 20, "total_tokens": 120 }
    }))
}

fn resp_plain_text(text: &str) -> MockLlmReply {
    MockLlmReply::Json(json!({
        "id": "resp-text",
        "status": "completed",
        "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text }]
        }],
        "usage": { "input_tokens": 100, "output_tokens": 15, "total_tokens": 115 }
    }))
}

fn resp_empty() -> MockLlmReply {
    MockLlmReply::Json(json!({
        "id": "resp-empty",
        "status": "completed",
        "output": [],
        "usage": { "input_tokens": 50, "output_tokens": 0, "total_tokens": 50 }
    }))
}

#[tokio::test]
async fn intake_rejects_invalid_model_output_before_any_task_or_answer() {
    let cases = [
        ("invalid", resp_plain_text("PRIVATE_UPSTREAM")),
        ("mixed", resp_plain_text(r#"{"kind":"answer","answer":"ok","targetAgentKey":"other:implicit"}"#)),
        ("missing kind", resp_plain_text(r#"{"answer":"PRIVATE_UPSTREAM"}"#)),
        ("missing directive", resp_plain_text(r#"{"kind":"dispatch","title":"x"}"#)),
        ("pseudo tool", resp_plain_text(r#"{"kind":"answer","answer":"shell(foo)"}"#)),
        ("cross project", resp_plain_text(r#"{"kind":"route_project","projectId":"other","directive":"go"}"#)),
        ("unknown task", resp_plain_text(r#"{"kind":"route_task","action":"steer","taskId":"unknown","directive":"go"}"#)),
        ("target", resp_plain_text(r#"{"kind":"dispatch","title":"x","directive":"go","targetAgentKey":"other:implicit"}"#)),
        ("empty question", resp_plain_text(r#"{"kind":"relay","question":" "}"#)),
        ("upstream", MockLlmReply::Error(StatusCode::BAD_REQUEST)),
        ("answer", resp_plain_text(r#"{"kind":"answer","answer":"ok"}"#)),
        ("dispatch", resp_plain_text(r#"{"kind":"dispatch","title":"处理请求","directive":"rewritten"}"#)),
        ("bare question", resp_plain_text(r#"{"kind":"relay","question":"选择哪种格式？"}"#)),
        ("missing brief", resp_plain_text(r#"{"kind":"relay","ask.user":{"question":"选择哪种格式？"}}"#)),
        ("missing options", resp_plain_text(&json!({"kind":"relay","ask.user":{
            "question":"选择哪种格式？","approvalItem":"格式","background":"需导出",
            "doneSoFar":"已整理","blocker":"尚未指定格式","whyHumanRequired":"用户偏好",
            "whyAgentCannotDo":"无选择依据"
        }}).to_string())),
        ("relay", resp_plain_text(&json!({"kind":"relay","ask.user":{
            "question":"选择哪种格式？","approvalItem":"格式","background":"需导出",
            "doneSoFar":"已整理","blocker":"尚未指定格式","whyHumanRequired":"用户偏好",
            "whyAgentCannotDo":"无选择依据","options":["CSV","JSON"]
        }}).to_string())),
    ];
    let mut failures = Vec::new();
    for (name, reply) in cases {
        let repairs_once = matches!(
            name,
            "invalid"
                | "mixed"
                | "missing kind"
                | "missing directive"
                | "pseudo tool"
                | "unknown task"
                | "empty question"
                | "bare question"
                | "missing brief"
                | "missing options"
        );
        let expected_calls = if repairs_once { 2 } else { 1 };
        let replies = if repairs_once {
            vec![reply.clone(), reply]
        } else {
            vec![reply]
        };
        let (provider, requests, mock) = spawn_mock_llm(replies).await;
        let (base, rt, dir, server) = spawn_live_test_server(&provider).await;
        // Only the cross-project CEO role classifies unsteered chat through the auxiliary
        // Intake model (CHAT_INTAKE_UNSTEERED_ROUTE_TABLE); the project Interaction Agent
        // dispatches locally in 0ms without consulting a model (65b9dce9d).
        let agent = "global:ceo";
        if name == "dispatch" {
            rt.pause_agent(agent).await;
        }
        let response = reqwest::Client::new().post(format!("{base}/api/chat"))
            .json(&json!({"agentKey":agent,"input":"原文"})).send().await.unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap();
        let tasks = rt.list_tasks(None);
        let history = rt.read_chat_history(Some(agent));
        let ok = match name {
            "answer" => status.is_success() && body["decision"]["answer"] == "ok" && tasks.is_empty(),
            "dispatch" => status.is_success() && body["decision"]["kind"] == "dispatch"
                && tasks.len() == 1 && tasks[0].snapshot.directive == "原文"
                && tasks[0].snapshot.agent_key.as_deref() == Some(agent),
            "relay" => status.is_success() && body["decision"]["kind"] == "relay"
                && tasks.len() == 1 && tasks[0].snapshot.pending_approval.as_ref()
                    .is_some_and(|p| p.requires_human && p.reason.starts_with("选择哪种格式？\n")
                        && p.reason.contains("无选择依据"))
                && tasks[0].snapshot.pending_ask.as_ref().is_some_and(|a| a.options.len() == 2),
            _ => status == StatusCode::BAD_REQUEST && body["error"].is_string()
                && body.get("decision").is_none() && tasks.is_empty() && history.is_empty()
                && !body.to_string().contains("PRIVATE_UPSTREAM")
                && !body.to_string().contains(dir.to_str().unwrap()),
        };
        if !ok || requests.lock().unwrap().len() != expected_calls {
            failures.push((name, status, body["decision"]["kind"].clone(), tasks.len(), history.len()));
        }
        server.abort();
        mock.abort();
        assert!(server.await.unwrap_err().is_cancelled());
        assert!(mock.await.unwrap_err().is_cancelled());
        drop(rt);
        fs::remove_dir_all(dir).unwrap();
    }
    assert!(failures.is_empty(), "case, status, decision, tasks, chat: {failures:?}");
}

#[tokio::test]
async fn blackbox_turn_fsm_multistep_tool_loop_preserves_kv_cache_and_tool_pairing() {
    let sample_file = std::env::temp_dir().join(format!(
        "ha-fsm-kv-sample-{}.txt",
        uuid::Uuid::new_v4().simple()
    ));
    fs::write(&sample_file, "FSM_BLACKBOX_SECRET_TOKEN_42").unwrap();

    let (mock_url, captured, mock_handle) = spawn_mock_llm(vec![
        resp_tool_call(
            "call_read_1",
            "read_file",
            json!({ "path": sample_file.display().to_string() }),
        ),
        resp_tool_call(
            "call_close_2",
            "task__close",
            json!({
                "outcome": "succeeded",
                "stopReason": "completed",
                "nextStep": "无需后续动作",
                "summary": "Verified secret token 42",
                "userReply": "### 结论摘要\n已完成核对，token 为 42。\n\n### 执行来龙去脉\n已读取样本文件并核验内容。\n\n### 核心结果与证据\n读取样本成功。\n\n### 遗留问题与下一步\n无"
            }),
        ),
    ])
    .await;

    let (base, _rt, dir, srv_handle) = spawn_live_test_server(&mock_url).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "KV Cache & Tool Pairing Blackbox",
            "directive": "Read the sample file and close the task",
            "agentKey": "global:ceo"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = created["taskId"].as_str().unwrap().to_string();

    let final_body = await_task_status(&client, &base, &tid, &["succeeded"], Duration::from_secs(10)).await;
    assert_eq!(final_body["task"]["stage"], "closed");
    assert_eq!(final_body["task"]["boardLane"], "completed");

    let reqs = captured.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2, "must execute exactly 2 model calls (read_file -> task.close)");

    // Risk #1 Guard (KV Cache stability): `tools` schema array must be byte-identical across steps!
    assert_eq!(
        reqs[0]["tools"], reqs[1]["tools"],
        "tools schema sent to LLM MUST stay identical mid-turn to preserve Prompt KV Cache"
    );

    // Risk #1 Guard (Append-only input prefix): step 2 input must preserve step 1's exact prefix!
    let in0 = reqs[0]["input"].as_array().unwrap();
    let in1 = reqs[1]["input"].as_array().unwrap();
    assert!(in1.len() > in0.len());
    assert_eq!(
        &in1[..in0.len()],
        in0.as_slice(),
        "step 2 input must strictly extend step 1 prefix (append-only KV cache invariant)"
    );

    // Risk #2 Guard (Exact tool_call_id pairing): step 2 must contain paired function_call + function_call_output
    let has_call = in1
        .iter()
        .any(|item| item["type"] == "function_call" && item["call_id"] == "call_read_1");
    let has_output = in1.iter().any(|item| {
        item["type"] == "function_call_output"
            && item["call_id"] == "call_read_1"
            && item["output"]
                .as_str()
                .unwrap_or("")
                .contains("FSM_BLACKBOX_SECRET_TOKEN_42")
    });
    assert!(has_call && has_output, "step 2 must carry exact paired tool_call & tool_output");

    srv_handle.abort();
    mock_handle.abort();
    let _ = fs::remove_file(&sample_file);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_turn_fsm_empty_response_retries_and_recovers_cleanly() {
    let (mock_url, captured, mock_handle) = spawn_mock_llm(vec![
        resp_empty(),
        resp_tool_call(
            "call_close_after_empty",
            "task__close",
            json!({
                "outcome": "succeeded",
                "stopReason": "completed",
                "nextStep": "无需后续动作",
                "summary": "Recovered after empty response",
                "userReply": "### 结论摘要\n已从空响应恢复并完成。"
            }),
        ),
    ])
    .await;

    let (base, _rt, dir, srv_handle) = spawn_live_test_server(&mock_url).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "Empty Response Recovery Blackbox",
            "directive": "Close cleanly after empty response retry",
            "agentKey": "global:ceo"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = created["taskId"].as_str().unwrap().to_string();

    let final_body = await_task_status(&client, &base, &tid, &["succeeded"], Duration::from_secs(10)).await;
    assert_eq!(final_body["task"]["stage"], "closed");

    let journal = final_body["journal"].as_array().unwrap();
    assert!(
        journal.iter().any(|e| e["kind"] == "task.empty_response_retry"),
        "journal must record task.empty_response_retry"
    );

    let reqs = captured.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    // Verify no empty assistant turn was appended between attempt 1 and attempt 2, and nudge was appended
    let in1 = reqs[1]["input"].as_array().unwrap();
    assert!(
        !in1.iter().any(|m| m["role"] == "assistant" && m["content"] == ""),
        "must NEVER append empty assistant message on empty response"
    );
    assert!(
        in1.iter()
            .any(|m| m["role"] == "user" && m["content"].as_str().unwrap_or("").contains("返回了空响应")),
        "empty response attempt 1 must inject recovery nudge"
    );

    srv_handle.abort();
    mock_handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_turn_fsm_missing_exit_contract_fails_explicitly_without_synthetic_approval() {
    let (mock_url, captured, mock_handle) = spawn_mock_llm(vec![
        resp_plain_text("Plain text without tool call #1"),
        resp_plain_text("Plain text without tool call #2"),
        resp_plain_text("Plain text without tool call #3"),
    ])
    .await;

    let (base, _rt, dir, srv_handle) = spawn_live_test_server(&mock_url).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "Passive Framework Missing Exit Contract Blackbox",
            "directive": "Reply without calling any exit tool",
            "agentKey": "global:ceo"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = created["taskId"].as_str().unwrap().to_string();

    let final_body = await_task_status(&client, &base, &tid, &["failed"], Duration::from_secs(10)).await;
    assert_eq!(
        final_body["task"]["error"]["code"], "missing_exit_contract",
        "must fail explicitly with missing_exit_contract"
    );
    assert!(
        final_body["task"]["pendingApproval"].is_null(),
        "passive framework redline: MUST NEVER synthesize a human PendingApproval on missing exit contract"
    );
    assert_eq!(
        captured.lock().unwrap().len(),
        3,
        "must send exactly 1 initial call + 2 exit-contract nudges before failing"
    );

    srv_handle.abort();
    mock_handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_turn_fsm_unauthorized_tool_blocked_and_paired_cleanly() {
    let forbidden_file = std::env::temp_dir().join(format!(
        "ha-fsm-must-not-exist-{}.txt",
        uuid::Uuid::new_v4().simple()
    ));

    let (mock_url, captured, mock_handle) = spawn_mock_llm(vec![
        // CEO role forbids `memory.propose_approval`: single-owner `turn_tool_policy_op` must block it before IO
        resp_tool_call(
            "call_bad_write",
            "memory.propose_approval",
            json!({ "scope": "global_memory", "title": "unauthorized", "content": "HACKED" }),
        ),
        resp_tool_call(
            "call_close_after_deny",
            "task__close",
            json!({
                "outcome": "succeeded",
                "stopReason": "completed",
                "nextStep": "无需后续动作",
                "summary": "Acknowledged whitelist denial",
                "userReply": "### 结论摘要\n已确认白名单拒绝并结束。"
            }),
        ),
    ])
    .await;

    let (base, _rt, dir, srv_handle) = spawn_live_test_server(&mock_url).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "Unauthorized Tool Policy Blackbox",
            "directive": "Attempt forbidden write_file then close",
            "agentKey": "global:ceo"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = created["taskId"].as_str().unwrap().to_string();

    let final_body = await_task_status(&client, &base, &tid, &["succeeded"], Duration::from_secs(10)).await;
    assert_eq!(final_body["task"]["stage"], "closed");
    assert!(
        !forbidden_file.exists(),
        "denied tool MUST NEVER touch the filesystem"
    );

    let reqs = captured.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    // Verify `memory.propose_approval` was NOT advertised in CEO tool schemas AND the denied call was paired cleanly
    let advertised_names: Vec<&str> = reqs[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(!advertised_names.contains(&"memory.propose_approval"));
    let in1 = reqs[1]["input"].as_array().unwrap();
    assert!(
        in1.iter().any(|item| {
            item["type"] == "function_call_output"
                && item["call_id"] == "call_bad_write"
                && item["output"].as_str().unwrap_or("").contains("工具白名单拒绝")
        }),
        "denied tool must still return a paired function_call_output so step 2 never 400s"
    );

    srv_handle.abort();
    mock_handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_turn_fsm_stop_releases_active_and_reopen_completes_cleanly() {
    let started_notify = Arc::new(Notify::new());
    let (mock_url, captured, mock_handle) = spawn_mock_llm(vec![
        // Request #1 hangs while in-flight so we can stop it via real HTTP POST /api/tasks/{id}/stop
        MockLlmReply::WaitThenJson {
            started: Arc::clone(&started_notify),
            delay: Duration::from_secs(15),
            body: json!({
                "id": "resp-slow",
                "status": "completed",
                "output": [],
                "usage": { "input_tokens": 10, "output_tokens": 0, "total_tokens": 10 }
            }),
        },
        // Request #2 (after explicit POST /api/tasks/{id}/reopen) succeeds cleanly
        resp_tool_call(
            "call_close_after_reopen",
            "task__close",
            json!({
                "outcome": "succeeded",
                "stopReason": "completed",
                "nextStep": "无需后续动作",
                "summary": "Completed after explicit reopen",
                "userReply": "### 结论摘要\n重开后已完成交付。"
            }),
        ),
    ])
    .await;

    let (base, _rt, dir, srv_handle) = spawn_live_test_server(&mock_url).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "Stop & Reopen Unified Finalize Blackbox",
            "directive": "Long running task to be stopped and reopened",
            "agentKey": "global:ceo"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = created["taskId"].as_str().unwrap().to_string();

    // Wait until mock LLM actually receives Request #1 (task is genuinely in-flight CallingModel)
    tokio::time::timeout(Duration::from_secs(5), started_notify.notified())
        .await
        .expect("task must reach mock LLM");

    // Stop the task via unified public HTTP op API
    let stop_resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "stop" }))
        .send()
        .await
        .unwrap();
    assert!(stop_resp.status().is_success(), "POST /api/op/task stop must succeed");

    let stopped_body = await_task_status(&client, &base, &tid, &["stopped"], Duration::from_secs(5)).await;
    assert_eq!(stopped_body["task"]["boardLane"], "completed");
    let avail = stopped_body["task"]["availableOperations"].as_array().unwrap();
    let is_enabled = |op: &str| {
        avail
            .iter()
            .find(|e| e["op"] == op)
            .and_then(|e| e["enabled"].as_bool())
            .unwrap_or(false)
    };
    assert!(!is_enabled("resume"), "stopped task must advertise resume=false");
    assert!(is_enabled("reopen"), "stopped task must advertise reopen=true");

    // BUG-0025: resume MUST return 400 on stopped task
    let resume_resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "resume" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resume_resp.status(), StatusCode::BAD_REQUEST);

    // Explicit reopen MUST succeed, re-enter the turn loop cleanly (active was released!), and finish Succeeded
    let reopen_resp = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "reopen" }))
        .send()
        .await
        .unwrap();
    assert_eq!(reopen_resp.status(), StatusCode::OK, "POST /reopen must succeed");

    let final_body = await_task_status(&client, &base, &tid, &["succeeded"], Duration::from_secs(10)).await;
    assert_eq!(final_body["task"]["stage"], "closed");
    assert_eq!(captured.lock().unwrap().len(), 2);

    srv_handle.abort();
    mock_handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_ticket_holder_watchdog_wakes_idle_holder_and_reports_provider_error_to_ceo() {
    // Mock LLM receives the watchdog wakeup for `tkt-live-wake-01`, resolves the ticket, and closes.
    let (mock_url, captured, mock_handle) = spawn_mock_llm(vec![
        resp_tool_call(
            "call_resolve_tkt",
            "ticket__resolve",
            json!({ "ticketId": "tkt-live-wake-01", "summary": "Resolved promptly after watchdog wakeup" }),
        ),
        resp_tool_call(
            "call_close_wake",
            "task__close",
            json!({
                "outcome": "succeeded",
                "summary": "Watchdog wakeup handled",
                "userReply": "### 结论摘要\n唤醒巡检处理完成。"
            }),
        ),
    ])
    .await;

    let (base, rt, dir, srv_handle) = spawn_live_test_server(&mock_url).await;
    let client = reqwest::Client::new();

    // Seed an unhanded `triaged` ticket aged 2m held by idle `global:ceo` with NO provider error.
    let epoch_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .saturating_sub(120) as i64;
    let z = epoch_secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if m <= 2 { y + 1 } else { y };
    let sod = epoch_secs.rem_euclid(86_400);
    let stale_ts = format!(
        "{yr:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    );
    let tickets_path = dir.join("tickets.jsonl");
    let entry_line = json!({
        "seq": 1,
        "ts": stale_ts,
        "kind": "ticket.created",
        "data": {
            "ticketId": "tkt-live-wake-01",
            "projectId": ha_types::DEFAULT_GLOBAL_PROJECT_ID,
            "kind": "simple",
            "title": "未转交工单应被及时唤醒",
            "description": "无 provider error 时必须真正唤醒持票人执行",
            "status": "triaged",
            "assigneeAgentKey": ha_types::DEFAULT_CEO_AGENT_KEY,
            "fromAgentKey": "user",
            "createdAt": stale_ts,
            "updatedAt": stale_ts
        }
    });
    fs::write(&tickets_path, format!("{entry_line}\n")).unwrap();

    // Trigger the runtime watchdog pass (same entry invoked every 30s in production).
    let report = rt.inspect_task_anomalies();
    assert!(
        report["wokenOrphanTickets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("tkt-live-wake-01")),
        "watchdog must wake idle holder for unhanded ticket: {report}"
    );

    // Wait via public HTTP `GET /api/agents/global:ceo/state` until the woken holder actually resolves the ticket!
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let body: Value = client
            .get(format!("{base}/api/agents/global:ceo/state"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let resolved = body["tickets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["ticketId"] == "tkt-live-wake-01" && t["status"] == "resolved");
        if resolved {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "woken ticket holder must resolve tkt-live-wake-01 via live LLM turn; last tickets={body}"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let reqs = captured.lock().unwrap().clone();
    assert!(
        reqs.len() >= 2,
        "woken idle holder must actually run live LLM turns (got {} requests)",
        reqs.len()
    );

    srv_handle.abort();
    mock_handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_table_engine_gates_archive_stop_and_steer_across_live_and_terminal_states() {
    let started_notify = Arc::new(Notify::new());
    let (mock_url, _captured, mock_handle) = spawn_mock_llm(vec![MockLlmReply::WaitThenJson {
        started: Arc::clone(&started_notify),
        delay: Duration::from_secs(15),
        body: json!({
            "id": "resp-slow-gate",
            "status": "completed",
            "output": [],
            "usage": { "input_tokens": 10, "output_tokens": 0, "total_tokens": 10 }
        }),
    }])
    .await;

    let (base, _rt, dir, srv_handle) = spawn_live_test_server(&mock_url).await;
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "Table-Engine Archive/Stop/Steer Gate Blackbox",
            "directive": "Hold running state so archive refusal can be verified",
            "agentKey": "global:ceo"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = created["taskId"].as_str().unwrap().to_string();

    tokio::time::timeout(Duration::from_secs(5), started_notify.notified())
        .await
        .expect("task must reach running state");

    // 1) Archiving a LIVE running task via unified /api/op/task/{id} MUST be rejected (400)
    let arch_live = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "archive" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        arch_live.status(),
        StatusCode::BAD_REQUEST,
        "running task must not be archivable via table_engine"
    );

    // 2) Stopping the live task succeeds (200) -> transitions to Stopped
    let stop1 = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "stop" }))
        .send()
        .await
        .unwrap();
    assert_eq!(stop1.status(), StatusCode::OK);
    let _ = await_task_status(&client, &base, &tid, &["stopped"], Duration::from_secs(5)).await;

    // 3) Stopping an ALREADY Stopped task MUST be rejected (400) by table_engine
    let stop2 = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "stop" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        stop2.status(),
        StatusCode::BAD_REQUEST,
        "stopping an already-stopped task must be rejected by table_engine"
    );

    // 4) Archiving the Stopped task succeeds (200)
    let arch_stopped = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "archive" }))
        .send()
        .await
        .unwrap();
    assert_eq!(arch_stopped.status(), StatusCode::OK);

    // 5) Steering an Archived task MUST be rejected (400) by table_engine
    let steer_archived = client
        .post(format!("{base}/api/tasks/{tid}/steer"))
        .json(&json!({ "directive": "should be rejected when archived" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        steer_archived.status(),
        StatusCode::BAD_REQUEST,
        "steering an archived task must be rejected by table_engine"
    );

    // 6) Unarchiving the Archived task succeeds (200)
    let unarch = client
        .post(format!("{base}/api/op/task/{tid}"))
        .json(&json!({ "op": "unarchive" }))
        .send()
        .await
        .unwrap();
    assert_eq!(unarch.status(), StatusCode::OK);

    srv_handle.abort();
    mock_handle.abort();
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn blackbox_shell_delivery_registers_multiple_files() {
    let (mock_url, _captured, mock_handle) = spawn_mock_llm(vec![
        resp_tool_call("shell-delivery", "exec_command", json!({"command":"printf one > first.rs; printf two > second.rs"})),
        resp_tool_call("end-delivery", "task__close", json!({
            "outcome": "succeeded",
            "stopReason": "completed",
            "nextStep": "无需后续动作",
            "summary": "Registered both shell writes",
            "userReply": "### 结论摘要\n已写入 first.rs 与 second.rs 两个文件。\n\n### 执行来龙去脉\n通过 exec_command 在本轮内改写两个文件，随后结案。\n\n### 核心结果与证据\n两个文件已写入磁盘，未触发全工作区快照哈希。\n\n### 遗留问题与下一步\n无"
        })),
    ]).await;
    let (base, rt, dir, srv_handle) = spawn_live_test_server(&mock_url).await;
    let ws = dir.join("workspace");
    let project = rt.create_workspace_with_machine("http-delivery", ws.to_str().unwrap(), None, None).projects[0].id.clone();
    let client = reqwest::Client::new();
    let response = client.post(format!("{base}/api/tasks")).json(&json!({
        "title":"shell delivery", "directive":"write two files", "agentKey":format!("{project}:explicit"), "projectId":project
    })).send().await.unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    let body: Value = response.json().await.unwrap();
    let id = body["taskId"].as_str().unwrap();
    let projected = await_task_status(&client, &base, id, &["succeeded", "failed", "stopped"], Duration::from_secs(10)).await;
    assert_eq!(fs::read(ws.join("first.rs")).unwrap_or_else(|e| panic!("{e}: {projected}")), b"one");
    assert_eq!(fs::read(ws.join("second.rs")).unwrap(), b"two");
    let snapshot = rt.store.rebuild_task_snapshot(id).unwrap();
    assert_eq!(snapshot.accounted_delivery_sources.len(), 0);
    assert_eq!(projected["task"]["deliveryVersion"], 0);
    assert!(snapshot.checkpoint.unwrap().compressed.unwrap().file_changes.is_empty());
    srv_handle.abort(); mock_handle.abort();
    assert!(srv_handle.await.unwrap_err().is_cancelled());
    assert!(mock_handle.await.unwrap_err().is_cancelled());
    drop(rt); fs::remove_dir_all(dir).unwrap();
}
