use ha_operators::subjects::s6_intake_settlement::IntakeSettlementAction;
use ha_runtime::{KernelRuntime, PrepareChatIntakeRequest, PreparedIntakeAction};
use ha_types::TaskSnapshot;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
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

async fn spawn_counting_intake_server(reply_json: String) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let addr = listener.local_addr().expect("listener addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let mut buf = vec![0u8; 8192];
            drop(sock.read(&mut buf).await);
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
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            drop(sock.write_all(resp.as_bytes()).await);
        }
    });
    (format!("http://127.0.0.1:{}/v1", addr.port()), hits)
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
    rt.insert_task_snapshot_for_test(snap);
}

#[tokio::test]
async fn deterministic_fastpath_skips_llm_on_idle_and_bound_root_task_routes_by_tag_and_falls_back_on_new_or_ambiguous() {
    let root = TempDataRoot::new("intake");
    let reply = r#"{"kind":"route_task","taskId":"task-root-1","action":"amend","directive":"LLM classified","sessionTitle":"多任务路由"}"#
        .to_string();
    let (base_url, llm_hits) = spawn_counting_intake_server(reply).await;
    let rt = build_real_provider_runtime(&root, &base_url);
    let agent_key = "demo:explicit";
    let session_id = "main";
    let future_cutoff = (10u64, "2099-01-01T00:00:00Z");

    // (a1) Idle fresh session (0 competing active tasks) -> deterministic Dispatch, 0 LLM calls.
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
    assert_eq!(llm_hits.load(Ordering::SeqCst), 0);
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

    // (a2) Bound active root task (explicit task_id) -> 0 LLM calls.
    seed_active_root_task(&rt, "task-root-1", agent_key, session_id, "goal:A");
    let bound_explicit = rt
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
            delivery_event_id: Some("ev-bound-1"),
            cutoff: None,
            confirm_transfer_ingress: false,
        })
        .await
        .expect("bound active root task intake must succeed");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 0);
    match bound_explicit.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::SteerExistingTask { task_id, .. }
            | IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-root-1");
            }
            other => panic!("expected SteerExistingTask/AmendExistingTask, got {other:?}"),
        },
        _ => panic!("expected Settlement for bound active root task"),
    }
    if let Some(g) = bound_explicit.guard {
        g.fail("test cleanup");
    }

    // (a3) Single active root without binding must be LLM-classified so a genuinely new
    // requirement can dispatch a fresh parallel task (1 LLM call), while a follow-up routes back.
    let classified = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "Refine error message",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("classify"),
            interactive_mode: None,
            delivery_event_id: Some("ev-bound-sess-1"),
            cutoff: Some(future_cutoff),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("single-task session intake must succeed");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 1);
    match classified.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-root-1");
            }
            other => panic!("expected AmendExistingTask, got {other:?}"),
        },
        _ => panic!("expected Settlement::AmendExistingTask for single-task session"),
    }
    if let Some(g) = classified.guard {
        g.fail("test cleanup");
    }

    // (b) Two competing active root tasks with tags; untagged message -> LLM fallback (+1 call).
    seed_active_root_task(&rt, "task-root-2", agent_key, session_id, "goal:B");
    let ambiguous = rt
        .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
            text: "Actually add caching to the other task",
            agent_key: Some(agent_key),
            session_id: Some(session_id),
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("classify"),
            interactive_mode: None,
            delivery_event_id: Some("ev-ambig-1"),
            cutoff: Some(future_cutoff),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("ambiguous multi-task intake should fall back cleanly to LLM");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 2);
    match ambiguous.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-root-1");
            }
            other => panic!("expected AmendExistingTask from LLM fallback, got {other:?}"),
        },
        _ => panic!("expected Settlement from LLM fallback"),
    }
    if let Some(g) = ambiguous.guard {
        g.fail("test cleanup");
    }

    // (c) Explicit tag mention routes deterministically to the tagged parallel task (0 LLM calls),
    // even though the other task is the most recently updated/default one.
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
        .expect("tagged intake must succeed");
    assert_eq!(llm_hits.load(Ordering::SeqCst), 2);
    match tagged.action {
        PreparedIntakeAction::Settlement(settled) => match &settled.0.action {
            IntakeSettlementAction::AmendExistingTask { task_id, .. } => {
                assert_eq!(task_id, "task-root-2");
            }
            other => panic!("expected AmendExistingTask routed by tag B, got {other:?}"),
        },
        _ => panic!("expected Settlement routed by tag"),
    }
    if let Some(g) = tagged.guard {
        g.fail("test cleanup");
    }
}
