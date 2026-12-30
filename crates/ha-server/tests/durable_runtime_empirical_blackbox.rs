//! Public HTTP & durable persistence empirical blackbox tests (Dual-Hypothesis compliant):
//! 1. Zero artificial request/call-count budget truncation: a single Explicit turn executes 14
//!    consecutive tool calls (> legacy 3-call and 10-call ceilings) over a real HTTP Responses
//!    stream to terminal `succeeded` while `GET /api/runtime/status` preserves standard
//!    `contextWindowTokens` (`262_144`).
//! 2. Step 2A deterministic forward DAG liveness & zero heuristic watchdog rescue: completing an
//!    upstream task via public HTTP immediately wakes its `dependsOn` downstream dependent to
//!    `succeeded`, whereas stopping an upstream task leaves the downstream blocked without
//!    heuristic rescue and permits explicit `inspect_stall` and `audit_dead_upstream` operations.
//! 3. Cold archive `.pack.jsonl` + `.pack.jsonl.idx` compaction & transparent HTTP journal readback:
//!    compacting closed tasks removes hot `tasks/<id>/` files, writes `.pack.jsonl.idx` sidecars,
//!    and serves `GET /api/tasks/{id}/journal` transparently over HTTP via O(1) byte-offset seek.

use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct IsolatedDir(PathBuf);

impl IsolatedDir {
    fn new(prefix: &str) -> Self {
        let base = std::env::var("HA_TMP_ROOT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if std::path::Path::new("/Volumes/extension/tmp").exists() {
                    PathBuf::from(ha_types::test_tmp_root())
                } else {
                    std::env::temp_dir().join("humanagent-empirical-bb")
                }
            });
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).expect("create isolated test dir");
        Self(dir)
    }
}

impl Drop for IsolatedDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn responses_tool_sse(call_id: &str, name: &str, args: Value, resp_id: &str) -> String {
    let args_str = serde_json::to_string(&args).unwrap();
    format!(
        "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({
            "type": "response.output_item.done",
            "item": {
                "type": "function_call",
                "call_id": call_id,
                "name": name,
                "arguments": args_str,
            }
        }),
        json!({
            "type": "response.completed",
            "response": {
                "id": resp_id,
                "status": "completed",
                "usage": { "input_tokens": 64, "output_tokens": 24, "total_tokens": 88 }
            }
        })
    )
}

async fn spawn_mock_responses_server(
    handler: impl Fn(usize, &Value) -> String + Send + Sync + 'static,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let total_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&total_calls);
    let handler = Arc::new(handler);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let calls_ref = Arc::clone(&calls_ref);
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 8192];
                let mut content_len = 0usize;
                let mut header_end = None;
                loop {
                    let Ok(n) = socket.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&buf[..pos]);
                            for line in hdr.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len {
                            break;
                        }
                    }
                }
                let Some(hend) = header_end else { return };
                let body_bytes = &buf[hend..(hend + content_len).min(buf.len())];
                let body: Value = serde_json::from_slice(body_bytes).unwrap_or_else(|_| json!({}));
                let idx = calls_ref.fetch_add(1, Ordering::SeqCst);
                let sse = (handler)(idx, &body);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                drop(socket.write_all(resp.as_bytes()).await);
                drop(socket.shutdown().await);
            });
        }
    });
    (format!("http://{addr}"), total_calls, handle)
}

async fn wait_http_task_status(
    client: &reqwest::Client,
    base: &str,
    task_id: &str,
    expected: &[&str],
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let body: Value = client
            .get(format!("{base}/api/tasks/{task_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let status = body["task"]["status"].as_str().unwrap_or("");
        if expected.contains(&status) {
            return body["task"].clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task {task_id} did not reach {expected:?}; last={body}"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn blackbox_no_artificial_request_budget_allows_14_consecutive_tool_calls_and_preserves_context_limits() {
    let root = IsolatedDir::new("ha-no-art-budget");
    let data_dir = root.0.join("data");
    let ws_dir = root.0.join("ws");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();
    fs::write(ws_dir.join("probe.txt"), "durable-runtime-probe-line\n").unwrap();

    let goal_step = Arc::new(AtomicUsize::new(0));
    let (rcc_url, _all_calls, mock_srv) = spawn_mock_responses_server(move |_idx, body| {
        if !body.to_string().contains("NO-ARTIFICIAL-BUDGET-14-STEPS") {
            return responses_tool_sse(
                "bg-end",
                "turn.end",
                json!({ "outcome": "succeeded", "deliveryOutcome": "investigated_only", "summary": "idle" }),
                "resp-bg",
            );
        }
        let step = goal_step.fetch_add(1, Ordering::SeqCst);
        if step < 14 {
            responses_tool_sse(
                &format!("read-step-{step}"),
                "read_file",
                json!({ "path": "probe.txt" }),
                &format!("resp-step-{step}"),
            )
        } else {
            responses_tool_sse(
                "turn-finish",
                "turn.end",
                json!({
                    "outcome": "succeeded",
                    "summary": "completed 14 consecutive tool calls without artificial truncation",
                    "userSummary": "已完成连续 14 次工具调用验证。"
                }),
                "resp-finish",
            )
        }
    })
    .await;

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_dir),
        provider: Some("rcc".into()),
        rcc_base_url: Some(rcc_url),
        model: Some("gpt-5.4".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        None,
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let http_srv = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });
    let client = reqwest::Client::new();

    // 1. Standard context window limit (262_144) remains enforced and observable on /api/runtime/status
    let rt_status: Value = client
        .get(format!("{base}/api/runtime/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rt_status["contextWindowTokens"], 262_144);
    assert!(
        rt_status.get("projection").is_some(),
        "GET /api/runtime/status must include authoritative projection: {rt_status}"
    );
    assert_eq!(
        rt_status["projection"]["tasksVersion"], rt_status["tasksVersion"],
        "projection.tasksVersion must match top-level tasksVersion"
    );

    // 2. Register workspace strictly via public HTTP gateway
    let ws_created: Value = client
        .post(format!("{base}/api/op/workspace/new"))
        .json(&json!({
            "op": "create",
            "name": "NoBudgetCapWS",
            "cwd": ws_dir.display().to_string(),
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let proj_id = ws_created["workspace"]["projects"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let explicit_key = format!("{proj_id}:explicit");

    // 3. Submit task via public POST /api/tasks and drive 14 consecutive tool calls + turn.end (15 model requests)
    let created_resp = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "14-step unthrottled tool loop",
            "directive": "NO-ARTIFICIAL-BUDGET-14-STEPS",
            "projectId": proj_id,
            "agentKey": explicit_key,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created_resp.status(), reqwest::StatusCode::CREATED);
    let created: Value = created_resp.json().await.unwrap();
    let tid = created["taskId"]
        .as_str()
        .or_else(|| created["snapshot"]["taskId"].as_str())
        .unwrap()
        .to_string();

    let settled = wait_http_task_status(&client, &base, &tid, &["succeeded", "failed"]).await;
    assert_eq!(
        settled["status"].as_str(),
        Some("succeeded"),
        "14 consecutive tool calls must complete without artificial budget failure: {settled}"
    );

    let journal: Value = client
        .get(format!("{base}/api/tasks/{tid}/journal"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries = journal["entries"].as_array().expect("journal entries");
    let ok_tool_results = entries
        .iter()
        .filter(|e| {
            e["kind"] == "tool.result"
                && e["data"]["name"] == "read_file"
                && e["data"]["ok"] == true
        })
        .count();
    assert_eq!(
        ok_tool_results, 14,
        "all 14 read_file tool calls must execute with ok=true and zero budget denials"
    );

    http_srv.abort();
    mock_srv.abort();
}

#[tokio::test]
async fn blackbox_step2a_forward_dag_wakeup_and_no_heuristic_rescue_on_dead_upstream() {
    let root = IsolatedDir::new("ha-step2a-forward-dag");
    let data_dir = root.0.join("data");
    let ws_dir = root.0.join("ws");
    fs::create_dir_all(&data_dir).unwrap();
    fs::create_dir_all(&ws_dir).unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_dir),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        None,
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let http_srv = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });
    let client = reqwest::Client::new();

    // Onboard workspace strictly via public HTTP
    let ws_created: Value = client
        .post(format!("{base}/api/op/workspace/new"))
        .json(&json!({
            "op": "create",
            "name": "Step2ADagWS",
            "cwd": ws_dir.display().to_string(),
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let proj_id = ws_created["workspace"]["projects"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let explicit_key = format!("{proj_id}:explicit");

    // 1. Pause project via public HTTP, enqueue upstream + downstream (`dependsOn`), then unpause:
    //    upstream completion must deterministically forward-wake downstream to `succeeded`.
    let pause_on = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({ "op": "pause", "paused": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(pause_on.status(), reqwest::StatusCode::OK);

    let up1: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "DAG Upstream Producer",
            "directive": "produce upstream artifact",
            "projectId": proj_id,
            "agentKey": explicit_key,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let up1_id = up1["taskId"]
        .as_str()
        .or_else(|| up1["snapshot"]["taskId"].as_str())
        .unwrap()
        .to_string();

    let down1: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "DAG Downstream Consumer",
            "directive": "consume upstream artifact",
            "projectId": proj_id,
            "agentKey": explicit_key,
            "dependsOn": [up1_id],
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let down1_id = down1["taskId"]
        .as_str()
        .or_else(|| down1["snapshot"]["taskId"].as_str())
        .unwrap()
        .to_string();

    let stall_missing_target = client
        .post(format!("{base}/api/op/task/{up1_id}"))
        .json(&json!({ "op": "inspect_stall" }))
        .send()
        .await
        .unwrap();
    assert_eq!(stall_missing_target.status(), reqwest::StatusCode::BAD_REQUEST);

    let stall_diag_ok = client
        .post(format!("{base}/api/op/task/{up1_id}"))
        .json(&json!({ "op": "inspect_stall", "target": "explicit" }))
        .send()
        .await
        .unwrap();
    assert_eq!(stall_diag_ok.status(), reqwest::StatusCode::OK);

    let pause_off = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({ "op": "pause", "paused": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(pause_off.status(), reqwest::StatusCode::OK);

    let up1_done = wait_http_task_status(&client, &base, &up1_id, &["succeeded"]).await;
    let down1_done = wait_http_task_status(&client, &base, &down1_id, &["succeeded"]).await;
    assert_eq!(up1_done["status"], "succeeded");
    assert_eq!(down1_done["status"], "succeeded");

    // 2. Dead upstream: stopping upstream while paused must NEVER heuristically rescue downstream
    //    into fake success; explicit `inspect_stall` and `audit_dead_upstream` remain available.
    client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({ "op": "pause", "paused": true }))
        .send()
        .await
        .unwrap();

    let up2: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "Aborted Upstream",
            "directive": "will be stopped",
            "projectId": proj_id,
            "agentKey": explicit_key,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let up2_id = up2["taskId"]
        .as_str()
        .or_else(|| up2["snapshot"]["taskId"].as_str())
        .unwrap()
        .to_string();

    let down2: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "Blocked Downstream Dependent",
            "directive": "must not be heuristically rescued",
            "projectId": proj_id,
            "agentKey": explicit_key,
            "dependsOn": [up2_id],
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let down2_id = down2["taskId"]
        .as_str()
        .or_else(|| down2["snapshot"]["taskId"].as_str())
        .unwrap()
        .to_string();

    let stop_up2 = client
        .post(format!("{base}/api/op/task/{up2_id}"))
        .json(&json!({ "op": "stop", "reason": "upstream aborted" }))
        .send()
        .await
        .unwrap();
    assert_eq!(stop_up2.status(), reqwest::StatusCode::OK);

    client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({ "op": "pause", "paused": false }))
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let down2_check: Value = client
        .get(format!("{base}/api/tasks/{down2_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_ne!(
        down2_check["task"]["status"].as_str(),
        Some("succeeded"),
        "dead-upstream dependent must never be heuristically rescued into succeeded: {down2_check}"
    );

    let stall_non_running = client
        .post(format!("{base}/api/op/task/{down2_id}"))
        .json(&json!({ "op": "inspect_stall", "target": "explicit" }))
        .send()
        .await
        .unwrap();
    assert_eq!(stall_non_running.status(), reqwest::StatusCode::BAD_REQUEST);

    let audit_dead = client
        .post(format!("{base}/api/op/project/{proj_id}"))
        .json(&json!({ "op": "audit_dead_upstream", "taskIds": [down2_id] }))
        .send()
        .await
        .unwrap();
    assert_eq!(audit_dead.status(), reqwest::StatusCode::CREATED);

    http_srv.abort();
}

#[tokio::test]
async fn blackbox_cold_archive_pack_idx_compaction_serves_transparent_http_journal_readback() {
    let root = IsolatedDir::new("ha-cold-pack-http");
    let data_dir = root.0.join("data");
    fs::create_dir_all(&data_dir).unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(data_dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let app = ha_server::build_router_with_options(
        Arc::clone(&rt),
        None,
        Arc::new(ha_server::auth::AllowAllPolicy),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let http_srv = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });
    let client = reqwest::Client::new();

    let created: Value = client
        .post(format!("{base}/api/tasks"))
        .json(&json!({
            "title": "Cold Archive Retry Task",
            "directive": "execute retry before packing [retry]",
            "projectId": "global",
            "agentKey": "global:ceo",
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tid = created["taskId"]
        .as_str()
        .or_else(|| created["snapshot"]["taskId"].as_str())
        .unwrap()
        .to_string();
    wait_http_task_status(&client, &base, &tid, &["succeeded"]).await;

    let journal_before: Value = client
        .get(format!("{base}/api/tasks/{tid}/journal"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let count_before = journal_before["entries"].as_array().unwrap().len();
    assert!(count_before >= 3);

    // Ensure task updatedAt < compaction cutoff for `days = 0`
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let report = rt.run_compaction(0, None, false).expect("compaction succeeds");
    assert!(report.tasks_packed >= 1, "expected closed task to be packed: {report:?}");
    assert!(
        !data_dir.join("tasks").join(&tid).exists(),
        "hot task directory must be removed once packed into monthly archive"
    );

    // Transparent HTTP readback via .pack.jsonl.idx O(1) byte-offset seek
    let journal_after: Value = client
        .get(format!("{base}/api/tasks/{tid}/journal"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries_after = journal_after["entries"].as_array().expect("packed journal entries");
    assert_eq!(entries_after.len(), count_before);
    assert!(entries_after.iter().any(|e| e["kind"] == "task.retry"));

    http_srv.abort();
}
