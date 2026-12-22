use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_runtime::KernelRuntime;
use ha_types::DEFAULT_CEO_AGENT_KEY;

struct Root(std::path::PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[tokio::test]
async fn receive_chat_without_endpoint_rejects_and_keeps_fifo_unacknowledged() {
    let root = Root(std::env::temp_dir().join(format!("ha-entry-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let mut cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(root.0.clone()),
        provider: Some("responses".into()),
        ..Default::default()
    }));
    cfg.provider_pool.clear();
    cfg.default_endpoint.base_url.clear();
    let rt = KernelRuntime::new(cfg, true);
    let agent = DEFAULT_CEO_AGENT_KEY;
    let result = rt.receive_chat("read", Some(agent), None, vec![]).await;
    let item = rt
        .enqueue_user_prompt_with_session_and_mcp(ha_runtime::EnqueuePromptRequest {
            agent_key: agent,
            session_id: None,
            text: "queued",
            images: vec![],
            provider_id: None,
            task_id: None,
            selected_mcp_servers: vec![],
        })
        .unwrap();
    rt.flush_queued_prompts_if_agent_idle(agent).await;
    assert!(result.is_err(), "endpoint failure became a chat success");
    assert_eq!(rt.list_queued_prompts_for_session(Some(agent), None).len(), 1);
    assert!(!matches!(rt.evaluate_user_fifo_item_ack(agent, &item.id, ha_operators::intake_op::UserFifoAckPhase::PreDispatchCheck), Ok(ha_operators::intake_op::UserFifoAckAction::AckAlreadyDelivered)));
    assert!(rt.list_tasks(None).is_empty());
    assert!(rt.read_chat_history(Some(agent)).is_empty());
}

#[tokio::test]
async fn intake_project_routes_and_task_ids_cannot_bypass_scope() {
    let root = Root(std::env::temp_dir().join(format!("ha-scope-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let rt = KernelRuntime::new(
        resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        })),
        true,
    );
    let ws = rt.create_workspace_with_machine("local", root.0.to_str().unwrap(), None, None);
    let pid = &ws.projects[0].id;
    let local = ha_types::default_explicit_agent_for_project(pid);
    let cwd = rt.find_project_cwd(pid);
    for sender in ["other:explicit", "other:ceo", "other:unknown"] {
        assert!(ha_operators::subjects::s6_intake_settlement::plan_cross_project_explicit_dispatch(
            sender,
            pid,
            cwd.clone(),
            "go",
            vec![],
            None,
            None,
        )
        .is_err());
    }
    assert!(rt.list_tasks(None).is_empty());
    assert!(rt.read_chat_history(Some(&local)).is_empty());
    let task = rt
        .create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "local".into(),
                directive: "before".into(),
                project_id: Some(pid.clone()),
                agent_key: Some(local.clone()),
                ..Default::default()
            },
            false,
            ha_runtime::CreateTrustLevel::Internal,
        )
        .unwrap();
    let id = &task.snapshot.task_id;
    assert!(rt
        .receive_chat("go", Some("other:explicit"), Some(id), vec![])
        .await
        .is_err());
    assert_eq!(rt.get_task(id).unwrap().snapshot.directive, "before");
    // SteerExistingTask only routes when the chat carries an explicit `steer` mode
    // (CHAT_INTAKE_BUSY_DISPATCH_TABLE: route_is_steer=true + target task id).
    let response = rt
        .receive_chat_with_provider("after", Some(&local), Some(id), vec![], None, Some("steer"))
        .await
        .unwrap();
    assert_eq!(response["decision"]["kind"], "steered");
    assert_eq!(response["decision"]["taskId"], *id);
    assert_eq!(rt.list_tasks(None).len(), 1);
}
