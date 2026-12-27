//! End-to-end blackbox tests for SEP-3415 (`io.modelcontextprotocol/events`) client support:
//! - Stdio `events/list` + `events/stream` (`active`, `event`, `heartbeat`, `terminated`) + concurrent `tools/call`
//! - Streamable HTTP Push (`events/stream`), Poll (`events/poll` + `truncated`), Webhook (`events/subscribe`,
//!   Standard Webhooks HMAC-SHA256 verification, invalid sig `401`, stale ts `401`, secret redaction, `events/unsubscribe`)
//! - Routing to `<project>:explicit` + duplicate `eventId` idempotency
//! - Persistence & startup recovery (`restore_subscriptions`)
//! - Kernel tool `mcp.list_events` & `mcp.events_manage` scoped to caller's project

use axum::response::sse::{Event, Sse};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use futures_util::{stream, StreamExt};
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use ring::hmac;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;

fn temp_test_dir(tag: &str) -> PathBuf {
    let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
        PathBuf::from("/Volumes/extension/tmp/humanagent")
    } else {
        std::env::temp_dir().join("humanagent-tests")
    };
    let dir = base.join(format!("ha-mcp-events-{tag}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn spawn_ha_server(
    dir: &PathBuf,
) -> (String, Arc<KernelRuntime>, tokio::task::JoinHandle<()>) {
    let ui_dir = dir.join("ui");
    std::fs::create_dir_all(&ui_dir).unwrap();
    std::fs::write(ui_dir.join("index.html"), "<!doctype html>").unwrap();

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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), rt, handle)
}

fn sign_standard_webhook(secret: &str, msg_id: &str, ts: i64, body: &[u8]) -> String {
    let key_bytes = ha_operators::mcp_op::decode_standard_webhook_secret(secret).unwrap();
    let key = hmac::Key::new(hmac::HMAC_SHA256, &key_bytes);
    let mut payload = Vec::new();
    payload.extend_from_slice(msg_id.as_bytes());
    payload.push(b'.');
    payload.extend_from_slice(ts.to_string().as_bytes());
    payload.push(b'.');
    payload.extend_from_slice(body);
    let sig = hmac::sign(&key, &payload);
    format!("v1,{}", ha_types::base64_encode(sig.as_ref()))
}

async fn wait_for<F>(desc: &str, mut cond: F)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for: {desc}");
}

#[tokio::test]
async fn stdio_events_stream_delivers_to_explicit_with_concurrent_tool_call() {
    let dir = temp_test_dir("stdio");
    let script_path = dir.join("stdio_events_mcp.py");
    std::fs::write(
        &script_path,
        r#"
import sys, json, threading, time

lock = threading.Lock()
def emit(obj):
    with lock:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()

def stream_worker(req_id, cursor):
    meta = {"io.modelcontextprotocol/subscriptionId": req_id}
    emit({"jsonrpc": "2.0", "method": "notifications/events/active", "params": {"cursor": "c0", "truncated": False, "heartbeatMs": 2000, "_meta": meta}})
    time.sleep(0.05)
    emit({"jsonrpc": "2.0", "method": "notifications/events/event", "params": {"eventId": "ev-dup-1", "name": "ci.failed", "timestamp": "2026-12-27T00:00:01Z", "data": {"build": 101}, "cursor": "c1", "_meta": meta}})
    time.sleep(0.05)
    # Duplicate eventId must be deduplicated
    emit({"jsonrpc": "2.0", "method": "notifications/events/event", "params": {"eventId": "ev-dup-1", "name": "ci.failed", "timestamp": "2026-12-27T00:00:01Z", "data": {"build": 101}, "cursor": "c1", "_meta": meta}})
    time.sleep(0.05)
    emit({"jsonrpc": "2.0", "method": "notifications/events/heartbeat", "params": {"cursor": "c2", "_meta": meta}})
    time.sleep(0.15)
    emit({"jsonrpc": "2.0", "method": "notifications/events/terminated", "params": {"reason": "done", "_meta": meta}})

for line in sys.stdin:
    m = json.loads(line)
    method = m.get("method")
    if method == "initialize":
        emit({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": "2025-06-18", "capabilities": {"extensions": {"io.modelcontextprotocol/events": {"listChanged": True}}}, "serverInfo": {"name": "stdio-ev", "version": "1"}}})
    elif method == "tools/list":
        emit({"jsonrpc": "2.0", "id": m["id"], "result": {"tools": [{"name": "ping", "description": "pong", "inputSchema": {"type": "object"}}]}})
    elif method == "tools/call":
        emit({"jsonrpc": "2.0", "id": m["id"], "result": {"content": [{"type": "text", "text": "pong-ok"}]}})
    elif method == "events/list":
        emit({"jsonrpc": "2.0", "id": m["id"], "result": {"events": [{"name": "ci.failed", "title": "CI Failed", "description": "Build failed", "delivery": ["push"], "inputSchema": {"type": "object"}, "payloadSchema": {"type": "object"}}]}})
    elif method == "events/stream":
        cur = (m.get("params") or {}).get("cursor")
        threading.Thread(target=stream_worker, args=(m["id"], cur), daemon=True).start()
"#,
    )
    .unwrap();

    let (base, rt, srv) = spawn_ha_server(&dir).await;
    let client = reqwest::Client::new();

    // Register stdio MCP server
    let resp = client
        .put(format!("{base}/api/mcp/servers/stdio-ev"))
        .json(&json!({
            "transport": "stdio",
            "command": "python3",
            "args": [script_path.to_string_lossy()],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Probe returns supportsEvents=true and events list
    let probe: Value = client
        .post(format!("{base}/api/mcp/servers/stdio-ev/probe"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe["status"]["supportsEvents"], true);
    assert_eq!(probe["status"]["eventsListChanged"], true);
    assert_eq!(probe["events"][0]["name"], "ci.failed");

    // Create Push subscription aligned to project `alpha` -> `alpha:explicit`
    let sub_resp = client
        .post(format!("{base}/api/mcp/event-subscriptions"))
        .json(&json!({
            "server": "stdio-ev",
            "eventName": "ci.failed",
            "projectId": "alpha",
            "arguments": {"repo": "demo"}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sub_resp.status(), 201);
    let sub_json: Value = sub_resp.json().await.unwrap();
    let sub_id = sub_json["subscription"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(sub_json["subscription"]["targetAgentKey"], "alpha:explicit");
    assert_eq!(sub_json["subscription"]["deliveryMode"], "push");

    // Concurrent tools/call succeeds while event stream is open
    let (ok, out) = rt
        .mcp_manager
        .call_tool(None, "stdio-ev", "ping", &json!({}), false)
        .await
        .unwrap();
    assert!(ok);
    assert_eq!(out, "pong-ok");

    // Wait for stream delivery + termination
    wait_for("stdio stream terminated with 1 deduplicated delivery", || {
        rt.mcp_events.get_subscription(&sub_id).is_some_and(|s| {
            s.delivered_count == 1
                && s.cursor.as_deref() == Some("c2")
                && s.status == ha_types::McpEventSubscriptionStatus::Terminated
        })
    })
    .await;

    // Verify task routed to `alpha:explicit` with untrusted framing
    let tasks = rt.list_tasks(None);
    let ev_task = tasks
        .iter()
        .find(|t| t.snapshot.directive.contains("ev-dup-1"))
        .expect("event task routed to alpha:explicit");
    assert_eq!(ev_task.snapshot.agent_key.as_deref(), Some("alpha:explicit"));
    assert_eq!(ev_task.snapshot.project_id.as_deref(), Some("alpha"));
    assert!(ev_task
        .snapshot
        .directive
        .contains("<mcp-event-payload untrusted=\"true\">"));

    srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn http_push_poll_webhook_recovery_and_kernel_tool_scoping() {
    let dir = temp_test_dir("http");
    let poll_calls = Arc::new(AtomicUsize::new(0));
    let sub_secret_store: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let unsub_calls = Arc::new(AtomicUsize::new(0));

    let mock_poll_calls = Arc::clone(&poll_calls);
    let mock_secret_store = Arc::clone(&sub_secret_store);
    let mock_unsub_calls = Arc::clone(&unsub_calls);
    let mock_router = Router::new().route(
        "/mcp",
        post(move |Json(req): Json<Value>| {
            let poll_calls = Arc::clone(&mock_poll_calls);
            let secret_store = Arc::clone(&mock_secret_store);
            let unsub_calls = Arc::clone(&mock_unsub_calls);
            async move {
                let id = req.get("id").cloned().unwrap_or(Value::Null);
                match req.get("method").and_then(Value::as_str) {
                    Some("initialize") => Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-06-18",
                            "capabilities": {
                                "extensions": {
                                    "io.modelcontextprotocol/events": { "listChanged": true }
                                }
                            },
                            "serverInfo": { "name": "mock-http", "version": "1.0" }
                        }
                    }))
                    .into_response(),
                    Some("notifications/initialized") => axum::http::StatusCode::ACCEPTED.into_response(),
                    Some("events/list") => Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "events": [
                                { "name": "push.ev", "description": "push", "delivery": ["push"] },
                                { "name": "poll.ev", "description": "poll", "delivery": ["poll"] },
                                { "name": "hook.ev", "description": "hook", "delivery": ["webhook"] }
                            ]
                        }
                    }))
                    .into_response(),
                    Some("events/stream") => {
                        let meta = json!({ "io.modelcontextprotocol/subscriptionId": id });
                        let frames = vec![
                            json!({"jsonrpc":"2.0","method":"notifications/events/active","params":{"cursor":"p0","truncated":false,"_meta":meta}}),
                            json!({"jsonrpc":"2.0","method":"notifications/events/event","params":{"eventId":"http-push-1","name":"push.ev","timestamp":"2026-12-27T00:00:00Z","data":{"n":1},"cursor":"p1","_meta":meta}}),
                        ];
                        let s = stream::iter(frames.into_iter().map(|v| {
                            Ok::<_, Infallible>(Event::default().data(v.to_string()))
                        }))
                        .chain(stream::pending());
                        Sse::new(s).into_response()
                    }
                    Some("events/poll") => {
                        let n = poll_calls.fetch_add(1, Ordering::SeqCst);
                        let result = if n == 0 {
                            json!({
                                "events": [{
                                    "eventId": "http-poll-1",
                                    "name": "poll.ev",
                                    "timestamp": "2026-12-27T00:00:02Z",
                                    "data": {"seq": 1},
                                    "cursor": "pc1"
                                }],
                                "cursor": "pc1",
                                "nextPollMs": 1000,
                                "truncated": true
                            })
                        } else {
                            json!({
                                "events": [],
                                "cursor": "pc1",
                                "nextPollMs": 10000,
                                "truncated": false
                            })
                        };
                        Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
                    }
                    Some("events/subscribe") => {
                        let secret = req["params"]["secret"].as_str().unwrap_or("").to_string();
                        *secret_store.lock().unwrap() = Some(secret);
                        Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "refreshBefore": "2099-01-01T00:00:00Z",
                                "cursor": "wc0",
                                "ttlMs": 3600000
                            }
                        }))
                        .into_response()
                    }
                    Some("events/unsubscribe") => {
                        unsub_calls.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"jsonrpc": "2.0", "id": id, "result": {}})).into_response()
                    }
                    other => panic!("unexpected mock method: {other:?}"),
                }
            }
        }),
    );

    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_url = format!("http://{}/mcp", mock_listener.local_addr().unwrap());
    let mock_srv = tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_router).await;
    });

    let (base, rt, srv) = spawn_ha_server(&dir).await;
    let client = reqwest::Client::new();

    // Register HTTP MCP server
    let resp = client
        .put(format!("{base}/api/mcp/servers/mock-http"))
        .json(&json!({
            "transport": "streamable_http",
            "url": mock_url,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // GET /api/mcp/servers/mock-http/events
    let evs: Value = client
        .get(format!("{base}/api/mcp/servers/mock-http/events"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(evs["events"].as_array().unwrap().len(), 3);

    // 1. Push subscription + pause/resume
    let push_sub: Value = client
        .post(format!("{base}/api/mcp/event-subscriptions"))
        .json(&json!({
            "server": "mock-http",
            "eventName": "push.ev",
            "projectId": "beta"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let push_id = push_sub["subscription"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    wait_for("http push delivered", || {
        rt.mcp_events.get_subscription(&push_id).is_some_and(|s| {
            s.delivered_count == 1 && s.cursor.as_deref() == Some("p1")
        })
    })
    .await;

    let paused: Value = client
        .post(format!("{base}/api/mcp/event-subscriptions/{push_id}/pause"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(paused["subscription"]["status"], "paused");

    let resumed: Value = client
        .post(format!("{base}/api/mcp/event-subscriptions/{push_id}/resume"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resumed["subscription"]["status"], "connecting");

    // 2. Poll subscription with truncated flag
    let poll_sub: Value = client
        .post(format!("{base}/api/mcp/event-subscriptions"))
        .json(&json!({
            "server": "mock-http",
            "eventName": "poll.ev",
            "projectId": "beta",
            "pollIntervalMs": 1000
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let poll_id = poll_sub["subscription"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    wait_for("http poll delivered with truncated flag", || {
        rt.mcp_events.get_subscription(&poll_id).is_some_and(|s| {
            s.delivered_count == 1 && s.truncated && s.cursor.as_deref() == Some("pc1")
        })
    })
    .await;
    // Both Push and Poll events for `beta` route into `beta:explicit`'s single shared session.
    // The reused session preserves its initial `directive` for KV-cache stability and appends
    // subsequent events to the task journal (`task.input`).
    let beta_task = rt
        .list_tasks(None)
        .into_iter()
        .find(|t| t.snapshot.agent_key.as_deref() == Some("beta:explicit"))
        .expect("beta:explicit session task exists");
    let beta_journal: Value = client
        .get(format!("{base}/api/tasks/{}/journal", beta_task.snapshot.task_id))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let beta_journal_text = serde_json::to_string(&beta_journal).unwrap();
    assert!(
        beta_journal_text.contains("http-poll-1"),
        "expected poll event in beta:explicit journal: {beta_journal_text}"
    );
    assert!(
        beta_journal_text.contains("truncated=true"),
        "expected truncated=true notice in beta:explicit journal: {beta_journal_text}"
    );

    // 3. Webhook subscription + HMAC verification + secret redaction + unsubscribe
    let hook_resp = client
        .post(format!("{base}/api/mcp/event-subscriptions"))
        .json(&json!({
            "server": "mock-http",
            "eventName": "hook.ev",
            "projectId": "gamma",
            "callbackUrl": "https://example.com/hook"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(hook_resp.status(), 201);
    let hook_body = hook_resp.text().await.unwrap();
    let secret = sub_secret_store.lock().unwrap().clone().expect("secret sent");
    assert!(!hook_body.contains(&secret), "webhook secret must be redacted in API response");
    let hook_json: Value = serde_json::from_str(&hook_body).unwrap();
    let hook_id = hook_json["subscription"]["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(hook_json["subscription"]["hasWebhookSecret"], true);

    let list_body = client
        .get(format!("{base}/api/mcp/event-subscriptions"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!list_body.contains(&secret), "webhook secret must be redacted in list response");

    let payload = serde_json::to_vec(&json!({
        "eventId": "wh-evt-1",
        "name": "hook.ev",
        "timestamp": "2026-12-27T00:00:03Z",
        "data": {"ok": true},
        "cursor": "wc1"
    }))
    .unwrap();
    let now_ts = chrono::Utc::now().timestamp();

    // Invalid signature -> 401
    let bad_sig = client
        .post(format!("{base}/api/mcp/webhooks/{hook_id}"))
        .header("webhook-id", "msg_1")
        .header("webhook-timestamp", now_ts.to_string())
        .header("webhook-signature", "v1,AAAAAAAAAAAAAAAA")
        .body(payload.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(bad_sig.status(), 401);

    // Stale timestamp -> 401
    let stale_ts = now_ts - 600;
    let stale_sig = sign_standard_webhook(&secret, "msg_1", stale_ts, &payload);
    let stale_resp = client
        .post(format!("{base}/api/mcp/webhooks/{hook_id}"))
        .header("webhook-id", "msg_1")
        .header("webhook-timestamp", stale_ts.to_string())
        .header("webhook-signature", stale_sig)
        .body(payload.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(stale_resp.status(), 401);

    // Valid signature -> 200 and wakes gamma:explicit
    let good_sig = sign_standard_webhook(&secret, "msg_1", now_ts, &payload);
    let good_resp = client
        .post(format!("{base}/api/mcp/webhooks/{hook_id}"))
        .header("webhook-id", "msg_1")
        .header("webhook-timestamp", now_ts.to_string())
        .header("webhook-signature", good_sig.clone())
        .body(payload.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(good_resp.status(), 200);
    let good_json: Value = good_resp.json().await.unwrap();
    assert_eq!(good_json["result"]["delivered"], 1);
    assert_eq!(good_json["result"]["deduped"], 0);

    // Duplicate delivery -> deduped: 1
    let dup_resp = client
        .post(format!("{base}/api/mcp/webhooks/{hook_id}"))
        .header("webhook-id", "msg_1")
        .header("webhook-timestamp", now_ts.to_string())
        .header("webhook-signature", good_sig)
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(dup_resp.status(), 200);
    let dup_json: Value = dup_resp.json().await.unwrap();
    assert_eq!(dup_json["result"]["deduped"], 1);

    // Delete webhook subscription calls events/unsubscribe
    let del_resp = client
        .delete(format!("{base}/api/mcp/event-subscriptions/{hook_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), 200);
    assert_eq!(unsub_calls.load(Ordering::SeqCst), 1);

    // 4. Restart recovery restores persisted subscriptions
    let restored_rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    restored_rt.mcp_events.restore_subscriptions(&restored_rt);
    let restored_list = restored_rt.mcp_events.list_subscriptions(Some("beta"), None);
    assert!(restored_list.iter().any(|s| s.subscription_id == push_id));
    assert!(restored_list.iter().any(|s| s.subscription_id == poll_id));

    // 5. Kernel tool scoping: beta:explicit cannot subscribe to alpha
    let beta_task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "beta explicit".into(),
                directive: "manage mcp events".into(),
                project_id: Some("beta".into()),
                initial_owner: Some("beta:explicit".into()),
                agent_key: Some("beta:explicit".into()),
                ..Default::default()
            },
            false,
            ha_runtime::task_lifecycle::CreateTrustLevel::Internal,
        )
        .unwrap();
    let cross_proj = client
        .post(format!("{base}/api/tasks/{}/kernel-tool", beta_task.snapshot.task_id))
        .json(&json!({
            "holder": "beta:explicit",
            "name": "mcp.events_manage",
            "arguments": {
                "action": "subscribe",
                "server": "mock-http",
                "eventName": "push.ev",
                "projectId": "alpha"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(cross_proj.status(), 200);
    let cross_proj_json: Value = cross_proj.json().await.unwrap();
    assert_eq!(cross_proj_json["ok"], false, "expected cross-project subscribe denial: {cross_proj_json}");

    let list_ev_tool = client
        .post(format!("{base}/api/tasks/{}/kernel-tool", beta_task.snapshot.task_id))
        .json(&json!({
            "holder": "beta:explicit",
            "name": "mcp.list_events",
            "arguments": { "server": "mock-http" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(list_ev_tool.status(), 200);
    let list_ev_json: Value = list_ev_tool.json().await.unwrap();
    assert_eq!(list_ev_json["ok"], true, "expected mcp.list_events ok: {list_ev_json}");

    srv.abort();
    mock_srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
