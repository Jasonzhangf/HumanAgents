use ha_operators::acp_op::{
    project_runtime_event_to_acp_notification, ACP_EVENT_KIND_TABLE,
};
use serde_json::json;

#[test]
fn acp_event_kind_table_covers_all_declared_aliases() {
    assert_eq!(ACP_EVENT_KIND_TABLE.len(), 13);
    for alias in [
        "model.delta",
        "chat.delta",
        "assistant.delta",
        "model.thought",
        "thought.delta",
        "tool.call",
        "tool.start",
        "tool.result",
        "tool.done",
        "plan.update",
        "task.plan",
        "approval.requested",
        "permission.request",
    ] {
        assert!(
            ACP_EVENT_KIND_TABLE.iter().any(|(key, _)| *key == alias),
            "missing alias {alias}"
        );
    }
}

#[test]
fn acp_event_projection_preserves_aliases_permission_and_fallback() {
    for alias in ["model.delta", "chat.delta", "assistant.delta"] {
        let event = json!({ "type": alias, "agentKey": "p1:explicit", "delta": "hi" });
        let n = project_runtime_event_to_acp_notification(&event, Some("p1:explicit")).unwrap();
        assert_eq!(n["method"], "session/update");
        assert_eq!(n["params"]["update"]["sessionUpdate"], "agent_message_chunk");
        assert_eq!(n["params"]["update"]["content"]["text"], "hi");
    }
    for alias in ["model.thought", "thought.delta"] {
        let event = json!({ "type": alias, "agentKey": "p1:explicit", "text": "hmm" });
        let n = project_runtime_event_to_acp_notification(&event, None).unwrap();
        assert_eq!(n["params"]["update"]["sessionUpdate"], "agent_thought_chunk");
        assert_eq!(n["params"]["update"]["content"]["text"], "hmm");
    }
    for alias in ["tool.call", "tool.start"] {
        let event = json!({
            "type": alias,
            "agentKey": "p1:explicit",
            "callId": "c1",
            "name": "read_file",
            "arguments": { "path": "a" }
        });
        let n = project_runtime_event_to_acp_notification(&event, None).unwrap();
        assert_eq!(n["params"]["update"]["sessionUpdate"], "tool_call");
        assert_eq!(n["params"]["update"]["toolCallId"], "c1");
        assert_eq!(n["params"]["update"]["title"], "read_file");
        assert_eq!(n["params"]["update"]["rawInput"]["path"], "a");
    }
    for (alias, ok, status) in [
        ("tool.result", true, "completed"),
        ("tool.done", false, "failed"),
    ] {
        let event = json!({
            "type": alias,
            "agentKey": "p1:explicit",
            "toolCallId": "c1",
            "ok": ok,
            "output": "done"
        });
        let n = project_runtime_event_to_acp_notification(&event, None).unwrap();
        assert_eq!(n["params"]["update"]["sessionUpdate"], "tool_call_update");
        assert_eq!(n["params"]["update"]["status"], status);
        assert_eq!(n["params"]["update"]["rawOutput"], "done");
    }
    for alias in ["plan.update", "task.plan"] {
        let event = json!({ "type": alias, "agentKey": "p1:explicit", "steps": [{"id": 1}] });
        let n = project_runtime_event_to_acp_notification(&event, None).unwrap();
        assert_eq!(n["params"]["update"]["sessionUpdate"], "plan");
        assert_eq!(n["params"]["update"]["entries"][0]["id"], 1);
    }
    for alias in ["approval.requested", "permission.request"] {
        let event = json!({
            "type": alias,
            "agentKey": "p1:explicit",
            "taskId": "t-1",
            "question": "allow?"
        });
        let n = project_runtime_event_to_acp_notification(&event, None).unwrap();
        assert_eq!(n["method"], "session/request_permission");
        assert_eq!(n["params"]["sessionId"], "p1:explicit");
        assert_eq!(n["params"]["taskId"], "t-1");
        assert_eq!(n["params"]["toolCall"]["title"], "allow?");
    }
    let unknown = json!({ "type": "custom.event", "agentKey": "p1:explicit", "payload": 7 });
    let n = project_runtime_event_to_acp_notification(&unknown, None).unwrap();
    assert_eq!(n["params"]["update"]["sessionUpdate"], "agent_message_chunk");
    assert_eq!(n["params"]["update"]["content"]["text"], "");
    assert_eq!(
        n["params"]["update"]["_meta"]["humanagent"]["eventType"],
        "custom.event"
    );
    assert!(project_runtime_event_to_acp_notification(
        &json!({ "type": "model.delta", "agentKey": "p1:explicit" }),
        Some("other:explicit")
    )
    .is_none());
}
