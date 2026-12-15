use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, KernelRuntime};
use ha_types::TaskStatus;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

struct Root(std::path::PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn run(window: usize, respond: impl FnMut(&Value) -> Value) -> (Vec<Value>, String) {
    let (requests, journal, _) = run_http(window, false, respond).await;
    (requests, journal)
}

async fn run_http(window: usize, backup: bool, mut respond: impl FnMut(&Value) -> Value) -> (Vec<Value>, String, Value) {
    let root = Root(std::env::temp_dir().join(format!("ha-budget-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(format!("http://{}", listener.local_addr().unwrap())),
        model: Some("gpt-budget".into()),
        ..Default::default()
    }));
    cfg.context_window_tokens = window;
    if backup {
        cfg.provider_pool.insert("standby".into(), serde_json::from_value(json!({
            "id":"standby", "kind":"http", "protocol":"responses", "model":"gpt-standby",
            "baseUrl": format!("http://{}", listener.local_addr().unwrap())
        })).unwrap());
        cfg.subagent_defaults.entry("explicit".into()).or_default().fallback_provider = Some("standby".into());
    }
    let rt = KernelRuntime::new(cfg, true);
    let cwd = root.0.to_str().unwrap();
    let ws = rt.create_workspace("budget", cwd);
    let project = ws.projects[0].id.clone();
    let key = ha_types::default_explicit_agent_for_project(&project);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "budget".into(),
                directive: "OLD_GOAL".into(),
                agent_key: Some(key.clone()),
                creator_id: Some(key),
                project_id: Some(project),
                workspace_cwd: Some(cwd.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let id = &task.snapshot.task_id;
    let path = rt.store.journal_path(id);
    rt.store
        .append(
            &path,
            "checkpoint",
            [
                ("checkpointId".into(), json!("error-probe")),
                ("outcome".into(), json!("failed")),
                ("title".into(), json!("PROBE_TITLE")),
                ("summary".into(), json!("PRIVATE_FAILURE_SUMMARY")),
            ]
            .into(),
        )
        .unwrap();
    rt.store
        .append(&path, "task.reopened", Default::default())
        .unwrap();
    rt.store
        .append(
            &path,
            "task.input",
            [
                ("text".into(), json!("NEW_GOAL")),
                ("source".into(), json!("user")),
            ]
            .into(),
        )
        .unwrap();
    let original_tasks = rt.store.list_task_ids();
    rt.enqueue(id).unwrap();
    let mut requests = vec![];
    let server = async {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut length = None;
            let mut session = None;
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = Some(n.trim().parse::<usize>().unwrap());
                }
                if let Some((key, value)) = line.split_once(':') {
                    if key.eq_ignore_ascii_case("session-id") {
                        session = Some(value.trim().to_string());
                    }
                }
            }
            let mut bytes = vec![0; length.unwrap()];
            socket.read_exact(&mut bytes).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            if body["stream"] == true {
                // A terminal provider failure can wake the CEO on this same test
                // listener before the status watcher gets its next poll.
                if let Some(other) = session.as_deref().and_then(|s| s.strip_prefix("ha-task-")).filter(|s| *s != id) {
                    let report = rt.store.rebuild_task_snapshot(other).expect("known escalation task");
                    assert_eq!(report.current_owner.as_deref(), Some(ha_types::DEFAULT_CEO_AGENT_KEY));
                    assert!(rt.store.replay(&path).iter().any(|e| e.kind == "checkpoint" && e.data["outcome"] == "failed"));
                    break;
                }
                assert_eq!(session, Some(format!("ha-task-{id}")));
            }
            // A retry must never create a replacement task. The separate CEO
            // notification above can only occur after terminal failure.
            assert_eq!(rt.store.list_task_ids(), original_tasks);
            let reply_body = respond(&body);
            let status = if reply_body.is_null() {
                "500 Server Error"
            } else if reply_body["error"].is_string() {
                "400 Bad Request"
            } else {
                "200 OK"
            };
            let response = reply_body.to_string();
            requests.push(body);
            let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response);
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    };
    let done = async {
        let started = std::time::Instant::now();
        loop {
            // Retry tests advance Tokio's virtual clock through ten backoffs.
            assert!(
                started.elapsed() < Duration::from_secs(12),
                "turn exceeded wall-clock deadline"
            );
            let status = rt.get_task(id).unwrap().snapshot.status;
            if matches!(
                status,
                TaskStatus::Failed | TaskStatus::Waiting | TaskStatus::Succeeded
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::pin!(done);
    let result = tokio::time::timeout(Duration::from_secs(600), async {
        tokio::select! {
            _ = server => done.await,
            _ = &mut done => (),
        }
    }).await;
    assert!(result.is_ok(),
            "turn did not finalize: {:?}, events: {:?}", rt.get_task(id).unwrap().snapshot.status,
            rt.store.replay(&path).iter().rev().take(10).map(|e| &e.kind).collect::<Vec<_>>());
    let rebuilt = rt.store.rebuild_task_snapshot(id).unwrap();
    assert_eq!(&rebuilt.task_id, id);
    assert_eq!(rebuilt.directive, "OLD_GOAL");
    assert!(rt.store.replay(&path).iter().any(|e| e.kind == "task.input" && e.data["text"] == "NEW_GOAL"));
    if rebuilt.status == TaskStatus::Failed {
        let checkpoint = rebuilt.checkpoint.as_ref().unwrap();
        assert_eq!(checkpoint.outcome, "failed");
        assert_ne!(checkpoint.checkpoint_id, "error-probe");
        assert_eq!(rebuilt.resume_checkpoint_id.as_ref(), Some(&checkpoint.checkpoint_id));
    }
    (requests, std::fs::read_to_string(path).unwrap(), rt.get_provider_health_report())
}

fn response(text: &str) -> Value {
    json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":text}]}]})
}

fn assert_terminal(journal: &str, code: &str, retries: usize) {
    assert_terminal_event(journal, "task.error", code, retries);
}

fn assert_terminal_event(journal: &str, kind: &str, code: &str, retries: usize) {
    let events = journal.lines().map(|line| serde_json::from_str::<ha_types::JournalEntry>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(events.iter().filter(|e| e.kind == "task.created").count(), 1);
    assert!(!events.iter().any(|e| e.kind == "task.closed"));
    let errors = events.iter().filter(|e| e.kind == kind).collect::<Vec<_>>();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].data["code"], code);
    assert_eq!(errors[0].data["retryable"], false);
    assert!(events.iter().any(|e| e.seq > errors[0].seq && e.kind == "checkpoint" && e.data["outcome"] == "failed"),
        "{:?}", events.iter().map(|e| &e.kind).collect::<Vec<_>>());
    let attempts = events.iter().filter(|e| e.kind == "task.retry").map(|e| {
        assert!(e.seq < errors[0].seq);
        assert!(e.data["delayMs"].as_u64().unwrap() > 0);
        assert_eq!(e.data["maxRetries"], 10);
        e.data["attempt"].as_u64().unwrap() as usize
    }).collect::<Vec<_>>();
    assert_eq!(attempts, (1..=retries).collect::<Vec<_>>());
}

async fn exhausted(backup: bool) {
    let (requests, journal, _) = run_http(131072, backup, |_| Value::Null).await;
    assert_eq!(requests.len(), 11);
    assert!(requests.iter().all(|r| r["input"] == requests[0]["input"]));
    assert!(requests[0]["input"].to_string().contains("NEW_GOAL"));
    assert_eq!(requests.iter().filter(|r| r["model"] == "gpt-standby").count(), if backup { 7 } else { 0 });
    assert_eq!(journal.matches("task.created").count(), 1);
    assert_eq!(journal.matches("task.retry").count(), 10);
    assert_terminal(&journal, "provider.500", 10);
}

#[tokio::test(start_paused = true)]
async fn turn_retry_no_backup() {
    exhausted(false).await;
}

#[tokio::test(start_paused = true)]
async fn turn_retry_shared_backup() {
    exhausted(true).await;
}

fn is_summary_rotation(request: &Value) -> bool {
    request
        .get("tools")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty)
}

#[tokio::test(start_paused = true)]
async fn turn_retry_handoff_failure_counts_against_the_selected_backup() {
    let (requests, journal, health) = run_http(131072, true, |r| {
        if r["model"] == "gpt-standby" && !is_summary_rotation(r) {
            work(1)
        } else {
            Value::Null
        }
    }).await;
    // Four retries reach standby. Only six remain for the handoff.
    assert_eq!(requests.len(), 12);
    assert_eq!(requests[4]["model"], "gpt-standby");
    assert!(requests[5..].iter().all(|r| r["stream"] == true && is_summary_rotation(r) && r["model"] == "gpt-standby"));
    assert!(requests[5..].iter().all(|r| r == &requests[5]));
    assert!(requests[5]["input"].to_string().contains("NEW_GOAL"));
    assert!(!journal.contains("turn.compacted"));
    assert_terminal(&journal, "provider.500", 10);
    let backup = health["providers"].as_array().unwrap().iter()
        .find(|row| row["providerId"] == "standby").unwrap();
    assert_eq!(backup["totalFailures"], 1);
    assert_eq!(backup["lastModel"], "gpt-standby");
}

#[tokio::test(start_paused = true)]
async fn turn_retry_shares_budget_across_tool_steps() {
    let mut n = 0;
    let (requests, journal) = run(131072, |_| {
        n += 1;
        match n {
            7 => json!({"status":"completed","output":[call("read","read_file",json!({"path":"alpha.txt"}))]}),
            14 => json!({"status":"completed","output":[call("close","task.close",json!({"summary":"complete"}))]}),
            _ => Value::Null,
        }
    }).await;
    assert_eq!(requests.len(), 12);
    assert_terminal(&journal, "provider.500", 10);
    assert!(requests[7..].iter().all(|r| r["input"] == requests[7]["input"]));
    assert!(requests[7]["input"].to_string().contains("NEW_GOAL"));
    assert!(requests[7]["input"].to_string().contains("function_call_output"));
}

#[tokio::test(start_paused = true)]
async fn turn_retry_permanent_error_stops() {
    let (requests, journal) = run(131072, |_| json!({"error":"cancelled HTTP 500"})).await;
    assert_eq!(requests.len(), 1);
    assert_terminal(&journal, "provider.400", 0);
    assert!(journal.contains("Client4xx"));
}

#[tokio::test]
async fn impossible_window_fails_before_any_model_request() {
    let (requests, journal) = run(128, |_| response("done")).await;
    assert_eq!(
        requests.len(),
        0,
        "even the frozen request exceeds the window"
    );
    assert!(journal.contains("task.failed") && journal.contains("context.budget"));
}

fn call(id: &str, name: &str, args: Value) -> Value {
    json!({"type":"function_call","call_id":id,"name":name,"arguments":args.to_string()})
}

fn close_after_handoff() -> Value {
    json!({"status":"completed","output":[call("close","task.close",json!({
        "summary": "complete",
        "userReply": "### 结论摘要\n已完成核查。\n\n### 执行来龙去脉\n上下文压缩后沿原任务继续核查。\n\n### 核心结果与证据\n已收到文件读取结果，交接后仍保留最新目标。\n\n### 遗留问题与下一步\n无。"
    }))]})
}

fn work(step: usize) -> Value {
    json!({"status":"completed","output":[
        {"type":"message","content":[{"type":"output_text","text":format!("START-{step}{}END-{step}", "历史".repeat(70_000))}]},
        call(&format!("a-{step}"), "read_file", json!({"path":"alpha.txt"})),
        call(&format!("b-{step}"), "read_file", json!({"path":"beta.txt"}))
    ]})
}

#[tokio::test]
async fn repeated_compactions_bound_both_requests_and_keep_latest_work() {
    let mut step = 0;
    let (requests, journal) = run(131072, |request| {
        assert_eq!(request["stream"], true, "every request must use streaming");
        if is_summary_rotation(request) {
            return response(&format!("SUMMARY-{step}"));
        }
        step += 1;
        if step <= 4 {
            work(step)
        } else {
            close_after_handoff()
        }
    })
    .await;
    assert_eq!(requests.len(), 9);
    for (i, req) in requests.iter().enumerate() {
        assert_eq!(req["stream"], true);
        assert_eq!(is_summary_rotation(req), i % 2 == 1);
        assert!(req["input"][0] == requests[0]["input"][0]);
        let input = req["input"].to_string();
        assert!(input.len() < 260_000, "giant history sent on request {i}");
        assert!(input.contains("NEW_GOAL"));
        assert!(input.contains("PROBE_TITLE") && !input.contains("PRIVATE_FAILURE_SUMMARY"));
        if i == 0 {
            continue;
        }
        let round = i.div_ceil(2);
        if i % 2 == 1 {
            let prompt = req["input"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap();
            assert!(prompt.contains("NEW_GOAL") && !prompt.contains("OLD_GOAL"));
            assert!(input.contains(&format!("END-{round}")));
        } else {
            assert!(req["tools"] == requests[0]["tools"]);
            assert!(input.contains(&format!("SUMMARY-{round}")));
            assert!(!input.contains(&format!("END-{round}")), "old bloated step must be rotated into checkpoint");
        }
    }
    assert_eq!(journal.matches("\"outcome\":\"continued\"").count(), 4);
    assert_eq!(journal.matches("turn.compacted").count(), 4);
    assert!(journal.contains("task.closed") && !journal.contains("task.failed"));
}

#[tokio::test]
async fn unusable_summary_never_releases_the_original_or_oversize_request() {
    for summary in [String::new(), "溢出".repeat(100_000)] {
        let mut first = true;
        let (requests, journal) = run(131072, |_| {
            if std::mem::take(&mut first) {
                work(1)
            } else {
                response(&summary)
            }
        })
        .await;
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1]["stream"], true);
        assert!(is_summary_rotation(&requests[1]));
        assert!(journal.contains("task.failed") && journal.contains("context.budget"));
        assert!(!journal.contains("turn.compacted"));
    }
}

#[tokio::test(start_paused = true)]
async fn handoff_retries_preserve_provider_identity_and_do_not_release_unfolded_input() {
    for failures in [3, 10, 11] {
        let mut attempts = 0;
        let (requests, journal) = run(131072, |req| {
            assert_eq!(req["stream"], true);
            if is_summary_rotation(req) {
                attempts += 1;
                if attempts <= failures {
                    Value::Null
                } else {
                    response("RECOVERED")
                }
            } else if attempts == 0 {
                work(1)
            } else if failures == 10 {
                // The successful handoff spent the last retry. The next
                // model step can start, but cannot retry its own failure.
                Value::Null
            } else {
                close_after_handoff()
            }
        })
        .await;
        assert_eq!(attempts, (failures + 1).min(11));
        assert!(requests[1..=attempts].windows(2).all(|w| w[0] == w[1]));
        if failures <= 10 {
            assert!(requests.last().unwrap()["input"]
                .to_string()
                .contains("RECOVERED"));
            assert_eq!(journal.matches("turn.compacted").count(), 1);
            if failures == 10 {
                assert_eq!(requests.len(), 13);
                assert_terminal(&journal, "provider.500", 10);
            } else {
                assert!(journal.contains("task.closed"));
            }
        } else {
            assert_eq!(requests.len(), 12);
            assert_terminal(&journal, "provider.500", 10);
            assert!(!journal.contains("turn.compacted"));
        }
    }
}

#[tokio::test]
async fn handoff_survives_more_work_than_the_evidence_excerpt() {
    let mut step = 0;
    let (requests, _) = run(131072, |req| {
        assert_eq!(req["stream"], true);
        if is_summary_rotation(req) {
            return response(
                if step == 1 || req["input"].to_string().contains("EARLY_DECISION") {
                    "EARLY_DECISION"
                } else {
                    "MISSING"
                },
            );
        }
        step += 1;
        match step {
            1 | 3 => work(step),
            2 => json!({"status":"completed","output":[
                {"type":"message","content":[{"type":"output_text","text":"x".repeat(42000)}]},
                call("middle","read_file",json!({"path":"alpha.txt"}))
            ]}),
            _ => close_after_handoff(),
        }
    })
    .await;
    assert_eq!(requests.len(), 6);
    for request in &requests[4..] {
        assert!(request["input"].to_string().contains("EARLY_DECISION"));
    }
}

#[test]
fn threshold_90_percent_never_compacts_at_153k_tokens_on_256k_window() {
    use ha_operators::context_op::budget::{
        decide_checkpoint_rotation, estimate, Action, Budget, RotationDecision, Stage,
    };
    let budget = Budget::for_window(262_144, 0, &[]);
    assert_eq!(budget.trigger, 235_929);
    // ~614 KB of ASCII Rust/JSON log output (~153.5K real tokens) must stay well under 235,929.
    let ascii_sample = "pub fn verify_chip_ports() { assert!(true); }\n".repeat(13_600);
    let est = estimate(&ascii_sample);
    assert!(est > 140_000 && est < 170_000, "calibrated ASCII estimate={est}");
    assert_eq!(budget.decide(Stage::Live, est), Action::Send);
    assert_eq!(decide_checkpoint_rotation(Action::Send, 12, 100), RotationDecision::NormalStep);
}

#[tokio::test]
async fn periodic_checkpoint_interval_rotates_via_streaming_summary_checkpoint() {
    let root = Root(std::env::temp_dir().join(format!("ha-periodic-ckpt-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("rcc".into()),
        rcc_base_url: Some(format!("http://{}", listener.local_addr().unwrap())),
        model: Some("gpt-periodic".into()),
        ..Default::default()
    }));
    cfg.checkpoint_interval_steps = 2;
    let rt = KernelRuntime::new(cfg, true);
    let cwd = root.0.to_str().unwrap();
    let ws = rt.create_workspace("periodic", cwd);
    let project = ws.projects[0].id.clone();
    let key = ha_types::default_explicit_agent_for_project(&project);
    let task = rt
        .create_task(
            TaskCreateInput {
                title: "periodic".into(),
                directive: "run steps and rotate checkpoint".into(),
                agent_key: Some(key.clone()),
                creator_id: Some(key),
                project_id: Some(project),
                workspace_cwd: Some(cwd.into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let id = &task.snapshot.task_id;
    let path = rt.store.journal_path(id);
    rt.enqueue(id).unwrap();

    let mut requests = Vec::new();
    let server = async {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut length = None;
            loop {
                let mut line = String::new();
                assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = Some(n.trim().parse::<usize>().unwrap());
                }
            }
            let mut bytes = vec![0; length.unwrap()];
            socket.read_exact(&mut bytes).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["stream"], true);
            requests.push(body.clone());
            let reply_json = if is_summary_rotation(&body) {
                response("PERIODIC-CHECKPOINT-SUMMARY")
            } else if requests.iter().filter(|r| !is_summary_rotation(r)).count() <= 2 {
                json!({"status":"completed","output":[call(&format!("step-{}", requests.len()), "read_file", json!({"path":"alpha.txt"}))]})
            } else {
                close_after_handoff()
            };
            let payload = reply_json.to_string();
            let http = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                payload.len(),
                payload
            );
            socket.write_all(http.as_bytes()).await.unwrap();
        }
    };
    let done = async {
        loop {
            let status = rt.get_task(id).unwrap().snapshot.status;
            if matches!(status, TaskStatus::Succeeded | TaskStatus::Failed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::pin!(done);
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            _ = server => done.await,
            _ = &mut done => (),
        }
    })
    .await
    .expect("periodic checkpoint turn finishes");

    assert_eq!(requests.len(), 4, "2 tool steps + 1 periodic checkpoint rotation + 1 close step");
    assert!(is_summary_rotation(&requests[2]), "3rd request must rotate into streaming checkpoint summary");
    assert!(!is_summary_rotation(&requests[3]));
    assert!(requests[3]["input"].to_string().contains("PERIODIC-CHECKPOINT-SUMMARY"));
    let journal = std::fs::read_to_string(&path).unwrap();
    assert_eq!(journal.matches("\"outcome\":\"continued\"").count(), 1);
    assert_eq!(journal.matches("turn.compacted").count(), 1);
    assert!(journal.contains("task.closed") && !journal.contains("task.failed"));
}
