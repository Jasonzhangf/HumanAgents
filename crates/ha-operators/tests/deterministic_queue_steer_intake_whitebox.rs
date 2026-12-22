use ha_operators::subjects::s6_escalation_intake::s6_chat_intake_route;
use ha_types::{
    ChatIntakeContext, ChatIntakeDispatchKind, ChatIntakeRouteRequest, TaskSnapshot, TaskStage,
    TaskStatus,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::json;

fn sample_task(id: &str, project_id: &str, agent_key: &str, status: TaskStatus) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": id,
        "title": "验证队列与转向路由",
        "directive": "deterministic queue/steer routing",
        "projectId": project_id,
        "creatorId": "user",
        "agentKey": agent_key,
        "currentOwner": agent_key,
        "ownerEpoch": 1,
        "taskCategory": "standard",
        "taskKind": "dev",
        "status": status,
        "stage": TaskStage::Executing,
        "turnCount": 1,
        "createdAt": "2026-12-21T00:00:00Z",
        "updatedAt": "2026-12-21T00:00:00Z"
    }))
    .expect("valid TaskSnapshot")
}

#[test]
fn real_provider_routes_deterministically_without_llm_classification() {
    for (agent_key, project_id) in [
        ("global:ceo", "global"),
        ("proj-a:explicit", "proj-a"),
        ("proj-a:tech_master", "proj-a"),
    ] {
        let live = sample_task("t-live", project_id, agent_key, TaskStatus::Running);
        let waiting = sample_task("t-wait", project_id, agent_key, TaskStatus::Waiting);

        // 1. Steer + live own-slot task -> SteerTask (never ClassifyNewOrSteer).
        let steer_busy = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![live.clone()],
                    agent_live_tasks: vec![live.clone()],
                    is_fake_provider: false,
                    mode: Some("steer".into()),
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "86正常启动了",
                    raw_agent_key: Some(agent_key),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("steer busy must succeed");
        assert!(
            matches!(steer_busy.dispatch, ChatIntakeDispatchKind::SteerTask { .. }),
            "agent={agent_key} mode=steer busy expected SteerTask, got {:?}",
            steer_busy.dispatch
        );

        // 2. Steer + idle -> DirectLocalDispatch (never ClassifyNewOrSteer).
        let steer_idle = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    is_fake_provider: false,
                    mode: Some("steer".into()),
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "新需求",
                    raw_agent_key: Some(agent_key),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("steer idle must succeed");
        assert!(
            matches!(steer_idle.dispatch, ChatIntakeDispatchKind::DirectLocalDispatch { .. }),
            "agent={agent_key} mode=steer idle expected DirectLocalDispatch, got {:?}",
            steer_idle.dispatch
        );

        // 3. Queue + live own-slot task (even waiting / not in active_tasks) -> Enqueue.
        let queue_waiting = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![],
                    agent_live_tasks: vec![waiting.clone()],
                    is_fake_provider: false,
                    mode: Some("queue".into()),
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "排队消息",
                    raw_agent_key: Some(agent_key),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("queue waiting must succeed");
        assert!(
            matches!(queue_waiting.dispatch, ChatIntakeDispatchKind::Enqueue { .. }),
            "agent={agent_key} mode=queue with waiting own-slot task expected Enqueue, got {:?}",
            queue_waiting.dispatch
        );

        // 4. Queue + idle -> DirectLocalDispatch (never ClassifyNewOrSteer).
        let queue_idle = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    is_fake_provider: false,
                    mode: Some("queue".into()),
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "空闲时排队提交",
                    raw_agent_key: Some(agent_key),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("queue idle must succeed");
        assert!(
            matches!(queue_idle.dispatch, ChatIntakeDispatchKind::DirectLocalDispatch { .. }),
            "agent={agent_key} mode=queue idle expected DirectLocalDispatch, got {:?}",
            queue_idle.dispatch
        );

        // 5. Default/omitted mode + real provider NEVER produces ClassifyNewOrSteer.
        let default_busy = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![live.clone()],
                    agent_live_tasks: vec![live],
                    is_fake_provider: false,
                    mode: None,
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "默认模式输入",
                    raw_agent_key: Some(agent_key),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("default busy must succeed");
        assert_ne!(
            default_busy.dispatch,
            ChatIntakeDispatchKind::ClassifyNewOrSteer,
            "real provider must NEVER emit ClassifyNewOrSteer for {agent_key}"
        );
    }
}
