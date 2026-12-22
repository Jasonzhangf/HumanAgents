use ha_config::{resolve_kernel_config, ConfigOverrides, ProviderPoolEntry};
use ha_operators::fsm::{
    evaluate_swarm_role_and_target_admission, parse_swarm_spawn_role_strict, RequestedSwarmRole,
    SwarmTopologyRoute,
};
use ha_operators::intake_op::chat_agent;
use ha_operators::status_projection_op::export_ui_status_schema_json;
use ha_runtime::KernelRuntime;
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let base = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from("/Volumes/extension/tmp/humanagent")
        } else {
            std::env::temp_dir().join("humanagent-tests")
        };
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn start_fake_responses_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let _ = sock.read(&mut buf).await;
                let sse = format!(
                    "event: response.output_item.done\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
                    json!({
                        "type": "response.output_item.done",
                        "item": {
                            "type": "function_call",
                            "call_id": "call-tm-close",
                            "name": "task_close",
                            "arguments": serde_json::to_string(&json!({
                                "taskId": "",
                                "outcome": "succeeded",
                                "summary": "tech_master completed direct technical probe"
                            })).unwrap(),
                        }
                    }),
                    json!({
                        "type": "response.completed",
                        "response": {
                            "id": "resp-tm-1",
                            "status": "completed",
                            "usage": { "input_tokens": 12, "output_tokens": 8, "total_tokens": 20 }
                        }
                    })
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}/v1")
}

#[test]
fn tech_master_canonical_identity_intake_swarm_role_and_ui_meta() {
    let parsed = ha_types::parse_canonical_agent_key("proj-a:tech_master").unwrap();
    assert_eq!(parsed.project_id, "proj-a");
    assert_eq!(parsed.role, ConsoleAgentRole::TechMaster);
    assert_eq!(parsed.canonical, "proj-a:tech_master");
    assert!(parsed.is_user_facing());

    let chat_parsed = chat_agent("proj-a:tech_master").expect("chat_agent must allow tech_master");
    assert_eq!(chat_parsed.role, ConsoleAgentRole::TechMaster);

    assert_eq!(
        parse_swarm_spawn_role_strict(Some("tech_master")).unwrap(),
        Some(RequestedSwarmRole::Subagent(SubagentRole::TechMaster))
    );
    assert_eq!(
        evaluate_swarm_role_and_target_admission(
            "proj-a:implicit",
            None,
            false,
            Some("proj-a"),
            None,
            Some("tech_master"),
        )
        .unwrap(),
        SwarmTopologyRoute::SameProjectSpawnSubagent {
            project_id: "proj-a".into(),
            assignee_agent_key: "proj-a:implicit".into(),
            subagent_role: SubagentRole::TechMaster,
        }
    );
    assert_eq!(
        evaluate_swarm_role_and_target_admission(
            "proj-a:explicit",
            None,
            false,
            Some("proj-a"),
            None,
            Some("tech_master"),
        )
        .unwrap(),
        SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
            project_id: "proj-a".into(),
            implicit_leader_key: "proj-a:implicit".into(),
        }
    );

    let schema = export_ui_status_schema_json();
    let tech_master = schema["agentRoles"]["tech_master"]
        .as_object()
        .expect("agentRoles.tech_master must be exported in the public UI schema");
    assert_eq!(tech_master["isUserFacing"], json!(true));
    assert_eq!(tech_master["isUserFacingSession"], json!(true));
    assert_eq!(tech_master["pinnedModel"], json!(false));
}

#[tokio::test]
async fn workspace_registry_migrates_legacy_projects_and_direct_chat_targets_tech_master() {
    let tmp = TempDirGuard::new("tech-master-role");
    let ws_dir = tmp.0.join("sample-proj");
    std::fs::create_dir_all(&ws_dir).unwrap();

    // Seed a legacy workspaces.json without any tech_master agent entries
    let legacy_registry = json!({
        "globalProjects": [{
            "id": "global",
            "name": "全局总控处理中心",
            "cwd": ws_dir.display().to_string(),
            "nameLocked": true,
            "liveTaskCount": 0,
            "highConcurrency": true,
            "maxConcurrency": 8,
            "agents": [
                { "key": "global:ceo", "role": "ceo", "name": "CEO", "live": true, "liveTaskCount": 0, "reportChannel": "全局控制台" },
                { "key": "global:implicit", "role": "implicit", "name": "隐式编排 Agent", "live": true, "liveTaskCount": 0, "reportChannel": "CEO 内部执行队列" }
            ]
        }],
        "workspaces": [{
            "id": "ws-legacy",
            "name": "legacy-ws",
            "cwd": ws_dir.display().to_string(),
            "projects": [{
                "id": "proj-legacy",
                "name": "legacy-proj",
                "cwd": ws_dir.display().to_string(),
                "nameLocked": false,
                "liveTaskCount": 0,
                "highConcurrency": true,
                "maxConcurrency": 8,
                "agents": [
                    { "key": "proj-legacy:explicit", "role": "explicit", "name": "交互 Agent", "live": true, "liveTaskCount": 0, "reportChannel": "工作区主会话" },
                    { "key": "proj-legacy:implicit", "role": "implicit", "name": "隐式 Agent", "live": true, "liveTaskCount": 0, "reportChannel": "内部执行队列" }
                ]
            }]
        }]
    });
    std::fs::write(
        tmp.0.join("workspaces.json"),
        serde_json::to_string_pretty(&legacy_registry).unwrap(),
    )
    .unwrap();

    let base_url = start_fake_responses_server().await;
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        ..Default::default()
    }));
    cfg.provider_pool.clear();
    cfg.provider_pool.insert(
        "fake-tm".into(),
        ProviderPoolEntry {
            id: "fake-tm".into(),
            kind: "http".into(),
            label: Some("Fake TechMaster".into()),
            enabled: true,
            protocol: Some("openai-responses".into()),
            base_url: Some(base_url),
            api_key: Some("test-key".into()),
            profile: None,
            model: Some("test-model".into()),
            models: vec!["test-model".into()],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: Some(15_000),
            first_response_timeout_ms: 15_000,
            max_tokens: 4096,
        },
    );
    cfg.default_provider_id = Some("fake-tm".into());
    cfg.default_model_id = Some("test-model".into());

    let rt = KernelRuntime::new(cfg, true);
    let reg = rt.list_workspaces();
    assert!(
        reg.global_projects[0]
            .agents
            .iter()
            .any(|a| a.key == "global:tech_master" && a.role == "tech_master"),
        "global project must gain global:tech_master on load"
    );
    assert!(
        reg.workspaces[0].projects[0]
            .agents
            .iter()
            .any(|a| a.key == "proj-legacy:tech_master" && a.role == "tech_master"),
        "persisted legacy project must gain <project>:tech_master on load"
    );

    // Pause project inference so the accepted task stays inspectable without racing fake backend
    let _ = rt.pause_project("proj-legacy").await;
    let accepted: Value = rt
        .receive_chat(
            "Inspect binary format",
            Some("proj-legacy:tech_master"),
            None,
            vec![],
        )
        .await
        .expect("direct chat to proj-legacy:tech_master must be accepted");

    let target_key = accepted
        .get("agentKey")
        .or_else(|| accepted.get("task").and_then(|t| t.get("agentKey")))
        .and_then(Value::as_str);
    assert_eq!(
        target_key,
        Some("proj-legacy:tech_master"),
        "direct chat to tech_master must stay bound to tech_master, got: {accepted}"
    );
}
