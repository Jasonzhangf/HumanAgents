use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::task_ops::TaskCreateInput;
use ha_runtime::{CreateTrustLevel, EnqueuePromptRequest, KernelRuntime, LiveTurnContext};
use ha_types::{InteractiveMode, SubagentRole};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = PathBuf::from(ha_types::test_tmp_root())
            .join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[tokio::test]
async fn interactive_mode_switching_isolates_streams_updates_snapshot_and_merges_latest_queue_mode() {
    let tmp = TempDirGuard::new("ha-tm-switch-bb");
    let ws_dir = tmp.0.join("ws");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(tmp.0.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    let rt = KernelRuntime::new(cfg, true);
    let ws = rt.create_workspace_with_machine("WS", ws_dir.to_str().unwrap(), None, None);
    let proj_id = ws.projects[0].id.clone();
    let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);

    let mk_input = |mode: Option<InteractiveMode>, directive: &str| TaskCreateInput {
        title: "二合一会话".into(),
        directive: directive.into(),
        project_id: Some(proj_id.clone()),
        agent_key: Some(explicit_key.clone()),
        initial_owner: Some(explicit_key.clone()),
        session_id: Some("main".into()),
        creator_id: Some("user".into()),
        workspace_cwd: Some(ws_dir.display().to_string()),
        interactive_mode: mode,
        ..Default::default()
    };

    // 1. Two isolated reuse streams inside the same (<project>:explicit, "main") session
    let normal1 = rt
        .create_task(mk_input(None, "初始普通模式"), true, CreateTrustLevel::Internal)
        .unwrap();
    let normal_tid = normal1.snapshot.task_id.clone();
    assert_eq!(normal1.snapshot.interactive_mode, None);
    assert_eq!(normal1.snapshot.policy_subagent_role(), None);

    let tm1 = rt
        .create_task(
            mk_input(Some(InteractiveMode::TechMaster), "切到技术大师"),
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    let tm_tid = tm1.snapshot.task_id.clone();
    assert_ne!(tm_tid, normal_tid);
    assert_eq!(tm1.snapshot.interactive_mode, Some(InteractiveMode::TechMaster));
    assert_eq!(
        tm1.snapshot.policy_subagent_role(),
        Some(SubagentRole::TechMaster)
    );

    let normal2 = rt
        .create_task(mk_input(None, "切回普通交互"), true, CreateTrustLevel::Internal)
        .unwrap();
    assert_ne!(normal2.snapshot.task_id, normal_tid);
    assert_eq!(normal2.snapshot.session_id.as_deref(), Some("main"));
    assert_eq!(normal2.snapshot.interactive_mode, None);

    let tm2 = rt
        .create_task(
            mk_input(Some(InteractiveMode::TechMaster), "再次切到技术大师"),
            true,
            CreateTrustLevel::Internal,
        )
        .unwrap();
    assert_ne!(tm2.snapshot.task_id, tm_tid);
    assert_eq!(tm2.snapshot.session_id.as_deref(), Some("main"));
    assert_eq!(tm2.snapshot.interactive_mode, Some(InteractiveMode::TechMaster));

    // 2. LiveTurnContext carries interactive_mode and task.updated can toggle/clear it cleanly
    let mut cached = LiveTurnContext::sample_for_test(
        &explicit_key,
        0,
        vec![ha_types::ModelMessage {
            role: ha_types::MessageRole::User,
            content: "cached prompt".to_string(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }],
    );
    cached.interactive_mode = Some(InteractiveMode::TechMaster);
    rt.save_live_turn_context(&normal_tid, cached);
    assert!(rt.has_live_turn_context(&normal_tid));

    let mut set_tm = BTreeMap::new();
    set_tm.insert(
        "interactiveMode".into(),
        serde_json::to_value(InteractiveMode::TechMaster).unwrap(),
    );
    rt.store
        .append(&rt.store.journal_path(&normal_tid), "task.updated", set_tm)
        .unwrap();
    rt.commit_task_state_and_broadcast(&normal_tid, "task.updated", json!({ "taskId": normal_tid }));
    assert_eq!(
        rt.get_task(&normal_tid).unwrap().snapshot.interactive_mode,
        Some(InteractiveMode::TechMaster)
    );
    assert_eq!(
        rt.get_task(&normal_tid).unwrap().snapshot.policy_subagent_role(),
        Some(SubagentRole::TechMaster)
    );

    let mut clear_tm = BTreeMap::new();
    clear_tm.insert("interactiveMode".into(), Value::Null);
    rt.store
        .append(&rt.store.journal_path(&normal_tid), "task.updated", clear_tm)
        .unwrap();
    rt.commit_task_state_and_broadcast(&normal_tid, "task.updated", json!({ "taskId": normal_tid }));
    assert_eq!(rt.get_task(&normal_tid).unwrap().snapshot.interactive_mode, None);
    assert_eq!(rt.get_task(&normal_tid).unwrap().snapshot.policy_subagent_role(), None);

    // 3. Merging queued prompts preserves the latest item's interactive_mode (TechMaster -> None => None)
    rt.enqueue_user_prompt_with_session_and_mcp(EnqueuePromptRequest {
        agent_key: &explicit_key,
        session_id: Some("main"),
        text: "先用技术大师看",
        images: Vec::new(),
        provider_id: None,
        task_id: None,
        selected_mcp_servers: Vec::new(),
        interactive_mode: Some(InteractiveMode::TechMaster),
    })
    .unwrap();
    rt.enqueue_user_prompt_with_session_and_mcp(EnqueuePromptRequest {
        agent_key: &explicit_key,
        session_id: Some("main"),
        text: "改回普通交互提问",
        images: Vec::new(),
        provider_id: None,
        task_id: None,
        selected_mcp_servers: Vec::new(),
        interactive_mode: None,
    })
    .unwrap();
    let merged = rt.merge_queued_prompts(&explicit_key, &[], None).unwrap();
    assert_eq!(
        merged.interactive_mode, None,
        "latest queued prompt in normal mode must override earlier tech_master mode"
    );
}
