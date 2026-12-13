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

async fn run(window: usize, mut respond: impl FnMut(&Value) -> Value) -> (Vec<Value>, String) {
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
    rt.enqueue(id).unwrap();
    let mut requests = vec![];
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
            let body = serde_json::from_slice(&bytes).unwrap();
            let reply_body = respond(&body);
            let status = if reply_body.is_null() {
                "500 Server Error"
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
    tokio::select! {
        _ = server => unreachable!(),
        result = tokio::time::timeout(Duration::from_secs(600), done) => assert!(result.is_ok(),
            "turn did not finalize: {:?}, events: {:?}", rt.get_task(id).unwrap().snapshot.status,
            rt.store.replay(&path).iter().rev().take(10).map(|e| &e.kind).collect::<Vec<_>>()),
    }
    (requests, std::fs::read_to_string(path).unwrap())
}

fn response(text: &str) -> Value {
    json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":text}]}]})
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
        if request["stream"] == false {
            return response(&format!("SUMMARY-{step}"));
        }
        step += 1;
        if step <= 4 {
            work(step)
        } else {
            json!({"status":"completed","output":[call("close","task.close",json!({"summary":"complete"}))]})
        }
    })
    .await;
    assert_eq!(requests.len(), 9);
    for (i, req) in requests.iter().enumerate() {
        assert_eq!(req["stream"], i % 2 == 0);
        assert!(req["tools"] == requests[0]["tools"]);
        assert!(req["input"][0] == requests[0]["input"][0]);
        let input = req["input"].to_string();
        assert!(input.len() < 260_000, "giant history sent on request {i}");
        assert!(input.contains("NEW_GOAL"));
        assert!(input.contains("PROBE_TITLE") && !input.contains("PRIVATE_FAILURE_SUMMARY"));
        if i == 0 {
            continue;
        }
        let round = i.div_ceil(2);
        assert!(input.contains(&format!("END-{round}")));
        let ids: Vec<_> = req["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["call_id"].as_str())
            .collect();
        assert_eq!(
            ids,
            [
                format!("a-{round}"),
                format!("b-{round}"),
                format!("a-{round}"),
                format!("b-{round}")
            ]
        );
        if i % 2 == 1 {
            let prompt = req["input"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap();
            assert!(prompt.contains("NEW_GOAL") && !prompt.contains("OLD_GOAL"));
        } else {
            assert!(input.contains(&format!("SUMMARY-{round}")));
        }
    }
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
        assert_eq!(requests[1]["stream"], false);
        assert!(journal.contains("task.failed") && journal.contains("context.budget"));
        assert!(!journal.contains("turn.compacted"));
    }
}

#[tokio::test(start_paused = true)]
async fn handoff_retries_preserve_provider_identity_and_do_not_release_unfolded_input() {
    for failures in [3, 11] {
        let mut attempts = 0;
        let (requests, journal) = run(131072, |req| {
            if req["stream"] == false {
                attempts += 1;
                if attempts <= failures {
                    Value::Null
                } else {
                    response("RECOVERED")
                }
            } else if attempts == 0 {
                work(1)
            } else {
                json!({"status":"completed","output":[call("close","task.close",json!({"summary":"complete"}))]})
            }
        })
        .await;
        assert_eq!(attempts, (failures + 1).min(11));
        assert!(requests[1..=attempts].windows(2).all(|w| w[0] == w[1]));
        if failures == 3 {
            assert!(requests.last().unwrap()["input"]
                .to_string()
                .contains("RECOVERED"));
            assert_eq!(journal.matches("turn.compacted").count(), 1);
        } else {
            assert_eq!(requests.len(), 12);
            assert!(journal.contains("provider.500") && journal.contains("task.failed"));
            assert!(!journal.contains("turn.compacted"));
        }
    }
}

#[tokio::test]
async fn handoff_survives_more_work_than_the_evidence_excerpt() {
    let mut step = 0;
    let (requests, _) = run(131072, |req| {
        if req["stream"] == false {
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
            _ => json!({"status":"completed","output":[call("close","task.close",json!({"summary":"complete"}))]}),
        }
    })
    .await;
    assert_eq!(requests.len(), 6);
    for request in &requests[4..] {
        assert!(request["input"].to_string().contains("EARLY_DECISION"));
    }
}
