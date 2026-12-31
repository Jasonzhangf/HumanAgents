use ha_operators::subjects::s6_intake_settlement::IntakeSettlementAction;
use ha_runtime::{ChatReceiveRequest, KernelRuntime, PrepareChatIntakeRequest, PreparedIntakeAction};
use ha_types::TaskSnapshot;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempDataRoot(PathBuf);
impl TempDataRoot {
    fn new(label: &str) -> Self {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir().join("humanagent")
        };
        let dir = temp_root.join(format!(
            "q2-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp data root");
        Self(dir)
    }
}
impl Drop for TempDataRoot {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[derive(Clone)]
enum MockReply {
    Sse(String),
    HttpError(u16, String),
}

async fn spawn_counting_intake_server(
    initial_reply: MockReply,
) -> (String, Arc<AtomicUsize>, Arc<Mutex<MockReply>>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    let reply_state = Arc::new(Mutex::new(initial_reply));
    let reply_bg = Arc::clone(&reply_state);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; 8192];
            drop(sock.read(&mut buf).await);
            let reply = reply_bg.lock().expect("lock mock reply").clone();
            let resp = match reply {
                MockReply::Sse(reply_json) => {
                    let chunk = json!({
                        "id": "chatcmpl-test",
                        "object": "chat.completion.chunk",
                        "choices": [{
                            "index": 0,
                            "delta": { "content": reply_json },
                            "finish_reason": null
                        }]
                    });
                    let done = json!({
                        "id": "chatcmpl-test",
                        "object": "chat.completion.chunk",
                        "choices": [{
                            "index": 0,
                            "delta": {},
                            "finish_reason": "stop"
                        }]
                    });
                    let body = format!("data: {chunk}\n\ndata: {done}\n\ndata: [DONE]\n\n");
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
                MockReply::HttpError(status, message) => {
                    let body = json!({ "error": { "message": message } }).to_string();
                    format!(
                        "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
            };
            drop(sock.write_all(resp.as_bytes()).await);
        }
    });
    (
        format!("http://127.0.0.1:{}/v1", addr.port()),
        hits,
        reply_state,
    )
}

fn build_real_provider_runtime(root: &TempDataRoot, base_url: &str) -> Arc<KernelRuntime> {
    let mut cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("http".into()),
        ..Default::default()
    }));
    cfg.provider_mode = "openai".to_string();
    cfg.provider_pool.insert(
        "test-mock".to_string(),
        ha_config::ProviderPoolEntry {
            id: "test-mock".to_string(),
            kind: "http".to_string(),
            label: Some("mock".to_string()),
            enabled: true,
            protocol: Some("openai-chat".to_string()),
            base_url: Some(base_url.to_string()),
            api_key: Some("test-key".to_string()),
            profile: None,
            model: Some("gpt-test".to_string()),
            models: vec!["gpt-test".to_string()],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: Some(10_000),
            first_response_timeout_ms: 10_000,
            max_tokens: 1024,
            send_prompt_cache_key: None,
            prompt_cache_retention: None,
            anthropic_cache_ttl: None,
        },
    );
    cfg.default_provider_id = Some("test-mock".to_string());
    KernelRuntime::new(cfg, false)
}

fn seed_active_root_task(
    rt: &Arc<KernelRuntime>,
    task_id: &str,
    agent_key: &str,
    session_id: &str,
    goal_tag: &str,
) {
    let project_id = ha_types::project_id_from_agent_key(agent_key).to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": task_id,
        "title": format!("Active root {task_id}"),
        "directive": "Initial goal",
        "projectId": project_id,
        "agentKey": agent_key,
        "sessionId": session_id,
        "currentOwner": agent_key,
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": now,
        "updatedAt": now,
        "activeGoalPatchSeq": 1,
        "goalPatches": [{
            "patchSeq": 1,
            "mode": "append",
            "text": format!("Task tag {goal_tag}"),
            "ts": now,
            "goalId": goal_tag,
            "goalStatus": "active"
        }]
    }))
    .expect("deserialize seeded root task");
    let mut created_data = BTreeMap::new();
    created_data.insert("taskId".into(), json!(task_id));
    created_data.insert("title".into(), json!(snap.title));
    created_data.insert("directive".into(), json!(snap.directive));
    created_data.insert("projectId".into(), json!(project_id));
    created_data.insert("agentKey".into(), json!(agent_key));
    created_data.insert("sessionId".into(), json!(session_id));
    created_data.insert("currentOwner".into(), json!(agent_key));
    created_data.insert("ownerEpoch".into(), json!(1u64));
    let jpath = rt.store.journal_path(task_id);
    rt.store
        .append(&jpath, "task.created", created_data)
        .expect("append task.created journal");
    let mut patch_data = BTreeMap::new();
    patch_data.insert("patchSeq".into(), json!(1u64));
    patch_data.insert("mode".into(), json!("append"));
    patch_data.insert("text".into(), json!(format!("Task tag {goal_tag}")));
    patch_data.insert("goalId".into(), json!(goal_tag));
    patch_data.insert("goalStatus".into(), json!("active"));
    rt.store
        .append(&jpath, "task.goal_amended", patch_data)
        .expect("append task.goal_amended journal");
    rt.insert_task_snapshot_for_test(snap);
}

#[tokio::test]
async fn scheme_b_only_explicit_task_steer_skips_llm_supports_multi_action_and_fails_closed() {
    let root = TempDataRoot::new("intake-scheme-b");
    let dispatch_reply =
        r#"{"kind":"dispatch","title":"新功能开发","directive":"Start a fresh feature","sessionTitle":"新功能"}"#
            .to_string();
    let (base_url, llm_hits, reply_state) =
        spawn_counting_intake_server(MockReply::Sse(dispatch_reply)).await;
    let rt = build_real_provider_runtime(&root, &base_url);
    let agent_key = "demo:explicit";
    let session_id = "main";
    let future_cutoff = (10u64, "2099-01-01T00:00:00Z");

    // 1. Idle session (0 active roots, mode="auto") -> LLM called (+1) and DispatchLocal returned.
    let idle = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "Start a fresh feature",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("auto"),
            interactive_mode: None,
            delivery_event_id: Some("ev-idle-1"),
            cutoff: None,
            confirm_transfer_ingress: false,
        })
        .await
        .expect("idle session intake must succeed");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 1);
    match idle.action {
        PreparedIntakeAction::Settlement(settled) => {
            assert!(matches!(
                settled.0.action,
                IntakeSettlementAction::DispatchLocal { .. }
            ));
        }
        _ => panic!("expected Settlement::DispatchLocal for idle session"),
    }
    if let Some(g) = idle.guard {
        g.fail("test cleanup");
    }

    // 2. Explicit task_id with mode="steer" -> 0 LLM calls (SteerExistingTask);
    //    explicit task_id with mode="auto" -> LLM called (+1).
    seed_active_root_task(&rt, "task-root-1", agent_key, session_id, "goal:A");
    let amend_reply =
        r#"{"kind":"route_task","taskId":"task-root-1","action":"amend","directive":"LLM classified","sessionTitle":"多任务路由"}"#
            .to_string();
    *reply_state.lock().expect("lock mock reply") = MockReply::Sse(amend_reply);

    let bound_steer = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "Pivot immediately",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: Some("task-root-1"),
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("steer"),
            interactive_mode: None,
            delivery_event_id: Some("ev-bound-steer-1"),
            cutoff: None,
            confirm_transfer_ingress: false,
        })
        .await
        .expect("explicit steer intake must succeed");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 1);
    match bound_steer.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::SteerExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-root-1");
            }
            other => panic!("expected SteerExistingTask, got {other:?}"),
        },
        _ => panic!("expected Settlement::SteerExistingTask for explicit steer"),
    }
    if let Some(g) = bound_steer.guard {
        g.fail("test cleanup");
    }

    let bound_auto = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "Also include unit tests",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: Some("task-root-1"),
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("auto"),
            interactive_mode: None,
            delivery_event_id: Some("ev-bound-auto-1"),
            cutoff: None,
            confirm_transfer_ingress: false,
        })
        .await
        .expect("explicit task_id with mode=auto must call LLM");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 2);
    match bound_auto.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-root-1");
            }
            other => panic!("expected AmendExistingTask, got {other:?}"),
        },
        _ => panic!("expected Settlement::AmendExistingTask for explicit auto"),
    }
    if let Some(g) = bound_auto.guard {
        g.fail("test cleanup");
    }

    // 3. Single active root without task_id (mode="auto" / "classify") -> LLM called (+1) and AmendExistingTask returned.
    let single_auto = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "Refine error message",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("auto"),
            interactive_mode: None,
            delivery_event_id: Some("ev-single-auto-1"),
            cutoff: Some(future_cutoff),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("single active root mode=auto intake must succeed");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 3);
    match single_auto.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-root-1");
            }
            other => panic!("expected AmendExistingTask, got {other:?}"),
        },
        _ => panic!("expected Settlement::AmendExistingTask for single-task auto"),
    }
    if let Some(g) = single_auto.guard {
        g.fail("test cleanup");
    }

    // 4. Two active roots + #B mention without task_id -> LLM called (+1) (no framework regex bypass).
    seed_active_root_task(&rt, "task-root-2", agent_key, session_id, "goal:B");
    let tag_b_reply =
        r#"{"kind":"route_task","taskId":"task-root-2","action":"amend","directive":"处理 B","sessionTitle":"多任务路由"}"#
            .to_string();
    *reply_state.lock().expect("lock mock reply") = MockReply::Sse(tag_b_reply);
    let tagged = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "请处理 #B 的验收",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("classify"),
            interactive_mode: None,
            delivery_event_id: Some("ev-tag-b-1"),
            cutoff: Some(future_cutoff),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("tagged intake must go through LLM");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 4);
    match tagged.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-root-2");
            }
            other => panic!("expected AmendExistingTask routed by LLM to task-root-2, got {other:?}"),
        },
        _ => panic!("expected Settlement routed by LLM"),
    }
    if let Some(g) = tagged.guard {
        g.fail("test cleanup");
    }

    // 5. Multi-action + extra structured keys JSON reply -> returns decisions (2 items: followup + dispatch),
    //    tasks (2 items), and extraKeys.priority == "high".
    let multi_reply = json!({
        "sessionTitle": "并行处理",
        "priority": "high",
        "actions": [
            { "kind": "route_task", "taskId": "task-root-1", "action": "amend", "directive": "A" },
            { "kind": "dispatch", "title": "新并行任务", "directive": "B" }
        ]
    })
    .to_string();
    *reply_state.lock().expect("lock mock reply") = MockReply::Sse(multi_reply);
    let multi_res = rt
        .receive_chat_with_session(ChatReceiveRequest {
            text: "同时补充 A 并新开并行任务 B",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("auto"),
            interactive_mode: None,
            delivery_event_id: Some("ev-multi-1"),
            selected_mcp_servers: Vec::new(),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("multi-action intake must succeed");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 5);
    let decisions = multi_res
        .get("decisions")
        .and_then(|v| v.as_array())
        .expect("multi-action response must include decisions array");
    assert_eq!(decisions.len(), 2);
    assert_eq!(
        decisions[0].get("kind").and_then(|v| v.as_str()),
        Some("followup")
    );
    assert_eq!(
        decisions[1].get("kind").and_then(|v| v.as_str()),
        Some("dispatch")
    );
    let tasks = multi_res
        .get("tasks")
        .and_then(|v| v.as_array())
        .expect("multi-action response must include tasks array");
    assert_eq!(tasks.len(), 2);
    // Each split action must carry its own directive rather than the combined raw prompt.
    let task1_jsonl = std::fs::read_to_string(rt.store.journal_path("task-root-1"))
        .expect("read task-root-1 journal file");
    let latest_input_text = task1_jsonl
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .rev()
        .find(|e| e.get("kind").and_then(|v| v.as_str()) == Some("task.input"))
        .and_then(|e| {
            e.pointer("/data/text")
                .and_then(|v| v.as_str())
                .map(ToString::to_string)
        })
        .unwrap_or_default();
    assert_eq!(
        latest_input_text, "A",
        "expected per-action directive 'A' recorded in task-root-1 journal, got: {latest_input_text:?}"
    );
    let dispatched_directive = tasks[1]
        .get("directive")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert_eq!(dispatched_directive, "B");
    assert_eq!(
        multi_res
            .get("extraKeys")
            .and_then(|v| v.get("priority"))
            .and_then(|v| v.as_str()),
        Some("high")
    );

    // 6. Upstream HTTP 500 without explicit steer -> fails closed (Err), never silently routes to active task.
    *reply_state.lock().expect("lock mock reply") =
        MockReply::HttpError(500, "upstream failure".to_string());
    let fail_closed = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "Do something when LLM is down",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("auto"),
            interactive_mode: None,
            delivery_event_id: Some("ev-fail-closed-1"),
            cutoff: Some(future_cutoff),
            confirm_transfer_ingress: false,
        })
        .await;
    assert!(
        fail_closed.is_err(),
        "upstream 500 without explicit steer must fail closed"
    );
    assert!(llm_hits.load(Ordering::SeqCst) > 5);
}
