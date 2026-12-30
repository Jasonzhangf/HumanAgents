use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{ChatReceiveRequest, CreateTrustLevel, KernelRuntime};
use ha_types::{FileChangeRecord, ToolCall};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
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
        let dir = temp_root.join(format!("ha-ckpt-handoff-{label}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp data root");
        Self(dir)
    }
}
impl Drop for TempDataRoot {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

async fn spawn_intake_reply_server(reply_json: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = vec![0u8; 8192];
            drop(sock.read(&mut buf).await);
            let chunk = json!({
                "id": "chatcmpl-test",
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": { "content": reply_json }, "finish_reason": null }]
            });
            let done = json!({
                "id": "chatcmpl-test",
                "object": "chat.completion.chunk",
                "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
            });
            let body = format!("data: {chunk}\n\ndata: {done}\n\ndata: [DONE]\n\n");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            drop(sock.write_all(resp.as_bytes()).await);
        }
    });
    format!("http://127.0.0.1:{}/v1", addr.port())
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

#[tokio::test]
async fn main_session_close_captures_child_files_and_survives_unrelated_followup_with_handoff() {
    let root = TempDataRoot::new("e2e");
    let base_url = spawn_intake_reply_server(
        json!({
            "kind": "dispatch",
            "title": "UI第1版开发",
            "directive": "这个UI的设计来完成第1版"
        })
        .to_string(),
    )
    .await;
    let rt = build_real_provider_runtime(&root, &base_url);
    let pid = "proj-nm-test";
    let explicit_key = format!("{pid}:explicit");
    let implicit_key = format!("{pid}:implicit");

    // 1. Parent explicit main session task.
    let parent = rt
        .create_task(
            TaskCreateInput {
                title: "方向控件融入内容四边".into(),
                directive: "先出四边方向控件交互原型".into(),
                project_id: Some(pid.into()),
                creator_id: Some("user".into()),
                initial_owner: Some(explicit_key.clone()),
                agent_key: Some(explicit_key.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create parent")
        .snapshot;
    let parent_id = parent.task_id.clone();

    // Parent previously had an in-progress checkpoint with stale keyFacts.
    let p_jp = rt.store.journal_path(&parent_id);
    rt.store
        .append(
            &p_jp,
            "checkpoint",
            BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-parent-wip")),
                ("title".into(), json!("执行中")),
                ("outcome".into(), json!("continued")),
                ("summary".into(), json!("排查中")),
                ("turnCount".into(), json!(1)),
                (
                    "compressed".into(),
                    json!({
                        "summary": "排查中",
                        "keyFacts": ["执行中，尚无源码或真实界面交付结论。"],
                        "artifacts": [],
                        "fileChanges": []
                    }),
                ),
            ]),
        )
        .expect("append stale parent ckpt");

    // 2. Child task produced written files and read history.
    let child = rt
        .create_task(
            TaskCreateInput {
                title: "实现原型HTML".into(),
                directive: "写入原型文件".into(),
                project_id: Some(pid.into()),
                parent_task_id: Some(parent_id.clone()),
                creator_id: Some(explicit_key.clone()),
                manager_id: Some(explicit_key.clone()),
                initial_owner: Some(implicit_key.clone()),
                agent_key: Some(implicit_key.clone()),
                session_id: Some("main".into()),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .expect("create child")
        .snapshot;
    let child_id = child.task_id.clone();
    let c_jp = rt.store.journal_path(&child_id);
    rt.store
        .append(
            &c_jp,
            "tool.call",
            BTreeMap::from([
                ("callId".into(), json!("c-read-1")),
                ("name".into(), json!("read_file")),
                ("arguments".into(), json!({ "path": "docs/ui-spec.md" })),
            ]),
        )
        .expect("child read call");
    rt.store
        .append(
            &c_jp,
            "tool.result",
            BTreeMap::from([
                ("callId".into(), json!("c-read-1")),
                ("name".into(), json!("read_file")),
                ("ok".into(), json!(true)),
                ("output".into(), json!("EDGE_NAV_SPEC_V1")),
            ]),
        )
        .expect("child read result");
    rt.store
        .append(
            &c_jp,
            "checkpoint",
            BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-child-done")),
                ("title".into(), json!("原型完成")),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("原型HTML已落盘")),
                ("turnCount".into(), json!(1)),
                (
                    "lookupHistory".into(),
                    json!(["[seq=2->3] read_file docs/ui-spec.md"]),
                ),
                (
                    "compressed".into(),
                    json!({
                        "summary": "原型HTML已落盘",
                        "keyFacts": ["原型HTML已写入 prototypes/edge-nav/index.html"],
                        "artifacts": [],
                        "fileChanges": [{
                            "path": "prototypes/edge-nav/index.html",
                            "added": 180,
                            "removed": 0,
                            "diff": "+<div id=\"edge-nav\"></div>"
                        }]
                    }),
                ),
            ]),
        )
        .expect("append child ckpt");
    rt.commit_task_state_and_broadcast(&child_id, "task.updated", json!({ "taskId": child_id }))
        .expect("refresh child snapshot");

    // Parent closes (before cascade_close_reviewed_children runs post-commit).
    let parent_snap = rt.store.rebuild_task_snapshot(&parent_id).expect("parent snap");
    let close_call = ToolCall {
        call_id: "call-close-1".into(),
        name: "task.close".into(),
        arguments: BTreeMap::from([
            ("taskId".into(), json!(parent_id)),
            ("outcome".into(), json!("succeeded")),
            ("summary".into(), json!("已交付四边方向控件交互原型")),
            (
                "userReply".into(),
                json!("已交付新版交互原型 prototypes/edge-nav/index.html，支持四边方向控制。"),
            ),
            (
                "closeoutChecklist".into(),
                json!({ "goalsDone": true, "verified": true, "resourcesCleaned": true }),
            ),
        ]),
    };
    let close_res = rt
        .handle_kernel_tool(
            &parent_id,
            &parent_snap,
            &explicit_key,
            &close_call,
            &[] as &[FileChangeRecord],
        )
        .await
        .expect("task.close resolves");
    assert!(close_res.ok, "task.close failed: {}", close_res.output);

    let closed_parent = rt.store.rebuild_task_snapshot(&parent_id).expect("closed parent");
    let term_ckpt = closed_parent
        .checkpoints
        .last()
        .expect("terminal checkpoint written");
    let comp = term_ckpt.compressed.as_ref().expect("compressed");
    assert!(
        comp.file_changes
            .iter()
            .any(|fc| fc.path == "prototypes/edge-nav/index.html"),
        "terminal checkpoint must include child written file BEFORE cascade_close: {:?}",
        comp.file_changes
    );
    assert!(
        term_ckpt
            .lookup_history
            .iter()
            .any(|l| l.contains(&child_id) && l.contains("docs/ui-spec.md")),
        "terminal checkpoint must include child read lookup tagged with child taskId: {:?}",
        term_ckpt.lookup_history
    );
    assert!(
        comp.key_facts
            .first()
            .is_some_and(|f| f.contains("prototypes/edge-nav/index.html")
                || f.contains("已交付四边方向控件交互原型")),
        "terminal key_facts[0] must be delivery conclusion, got: {:?}",
        comp.key_facts
    );

    // 3. Simulate global:memory memorizing the closed task, then send unrelated-wording follow-up.
    rt.record_checkpoint_to_stream_memory(
        pid,
        &parent_id,
        &term_ckpt.checkpoint_id,
        &closed_parent.title,
        &term_ckpt.summary,
    );
    let _intake_res = rt
        .receive_chat_with_session(ChatReceiveRequest {
            text: "这个UI的设计来完成第1版",
            agent_key: Some(&explicit_key),
            session_id: Some("main"),
            task_id: None,
            images: Vec::new(),
            provider_id: Some("test-mock"),
            model_override: None,
            mode: Some("classify"),
            interactive_mode: None,
            delivery_event_id: Some("ev-ui-v1"),
            selected_mcp_servers: Vec::new(),
            confirm_transfer_ingress: false,
        })
        .await
        .expect("chat intake succeeds");

    let after_intake = rt.store.rebuild_task_snapshot(&parent_id).expect("after intake");
    assert!(
        !after_intake.archived,
        "framework must NOT auto-archive main session task on unrelated wording"
    );
    let chat_entries = rt.read_chat_history(Some(&explicit_key));
    assert!(
        !chat_entries.iter().any(|e| e.kind == "session.checkpoints_evicted"),
        "framework must NOT emit session.checkpoints_evicted"
    );
}
