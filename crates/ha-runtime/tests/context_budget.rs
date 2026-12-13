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
            let response = respond(&body).to_string();
            requests.push(body);
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response);
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    };
    let done = async {
        loop {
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
        result = tokio::time::timeout(Duration::from_secs(12), done) => assert!(result.is_ok(),
            "turn did not finalize: {:?}, events: {:?}", rt.get_task(id).unwrap().snapshot.status,
            rt.store.replay(&path).iter().rev().take(10).map(|e| &e.kind).collect::<Vec<_>>()),
    }
    (requests, std::fs::read_to_string(path).unwrap())
}

fn response(text: &str) -> Value {
    json!({"output":[{"type":"message","content":[{"type":"output_text","text":text}]}]})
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
    json!({"output":[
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
            json!({"output":[call("close","task.close",json!({"summary":"complete"}))]})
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
