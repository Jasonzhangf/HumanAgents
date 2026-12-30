use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

fn http_effects(res: &Value) -> Vec<(String, String)> {
    res["payload"]["httpEffects"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|ef| {
                    (
                        ef["tag"].as_str().unwrap_or("").to_string(),
                        ef["request"]["url"].as_str().unwrap_or("").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn sse_activity_events_do_not_storm_snapshot_runtime_status_or_repeated_journals() {
    assert_eq!(
        dispatch(json!({ "cmd": "boot", "viewport_width_px": 1440, "live_sync": true }))["ok"],
        true
    );
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "workspaces": [
                    {
                        "id": "ws-a",
                        "name": "proj-a",
                        "cwd": "/srv/a",
                        "projects": [{
                            "id": "proj-a",
                            "name": "proj-a",
                            "cwd": "/srv/a",
                            "agents": [{ "key": "proj-a:explicit", "role": "explicit", "name": "交互" }]
                        }]
                    },
                    {
                        "id": "ws-b",
                        "name": "proj-b",
                        "cwd": "/srv/b",
                        "projects": [{
                            "id": "proj-b",
                            "name": "proj-b",
                            "cwd": "/srv/b",
                            "agents": [{ "key": "proj-b:explicit", "role": "explicit", "name": "交互" }]
                        }]
                    }
                ]
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-a" }
    }));

    let snap_payload = json!({
        "tasksVersion": 100,
        "activeTasks": [
            {
                "taskId": "task-active",
                "title": "Active task",
                "projectId": "proj-a",
                "agentKey": "proj-a:explicit",
                "sessionId": "main",
                "ownerEpoch": 2,
                "status": "running",
                "updatedAt": "2026-12-30T03:00:00Z"
            },
            {
                "taskId": "task-other",
                "title": "Other project task",
                "projectId": "proj-b",
                "agentKey": "proj-b:explicit",
                "sessionId": "main",
                "ownerEpoch": 2,
                "status": "running",
                "updatedAt": "2026-12-30T03:00:00Z"
            }
        ]
    });

    // First snapshot queues initial detail hydration for active session task.
    let first_snap = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": snap_payload.to_string()
        }
    }));
    let first_tags: Vec<String> = http_effects(&first_snap).into_iter().map(|(t, _)| t).collect();
    assert!(
        first_tags.iter().any(|t| t == "live_journal:task-active"),
        "initial snapshot must hydrate missing task_details for active task: {first_tags:?}"
    );

    // Populate task_details for task-active with matching status="running".
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "live_journal:task-active",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "task": {
                    "taskId": "task-active",
                    "title": "Active task",
                    "projectId": "proj-a",
                    "agentKey": "proj-a:explicit",
                    "status": "running",
                    "ownerEpoch": 2
                },
                "journal": [],
                "trace": []
            }).to_string()
        }
    }));

    // Second snapshot with unchanged status must NOT re-fetch live_journal:task-active.
    let second_snap = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": snap_payload.to_string()
        }
    }));
    let second_tags: Vec<String> = http_effects(&second_snap).into_iter().map(|(t, _)| t).collect();
    assert!(
        !second_tags.iter().any(|t| t == "live_journal:task-active"),
        "unchanged snapshot must not re-fetch already-hydrated live_journal: {second_tags:?}"
    );

    // High-frequency activity events for ANOTHER known task must emit ZERO HTTP effects.
    for (seq, kind) in [(101, "tool.started"), (102, "model.text"), (103, "tool.completed")] {
        let ev = dispatch(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "ingest_sse_event",
                "event_name": "update",
                "seq": seq,
                "data_json": json!({
                    "seq": seq,
                    "kind": kind,
                    "data": {
                        "taskId": "task-other",
                        "lastActivityAt": "2026-12-30T03:00:05Z",
                        "lastExecutionAt": "2026-12-30T03:00:05Z",
                        "liveStats": {
                            "model": "auto",
                            "inputTokens": 2000,
                            "cachedInputTokens": 1800,
                            "outputTokens": 100
                        }
                    }
                }).to_string()
            }
        }));
        let tags: Vec<String> = http_effects(&ev).into_iter().map(|(t, _)| t).collect();
        assert!(
            tags.is_empty(),
            "SSE {kind} for other-project known task must not trigger HTTP fetches, got: {tags:?}"
        );
    }

    // High-frequency activity event for active-session task must ONLY fetch its live_journal
    // (zero state_snapshot, zero runtime_status).
    let active_ev = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 104,
            "data_json": json!({
                "seq": 104,
                "kind": "tool.completed",
                "data": {
                    "taskId": "task-active",
                    "name": "exec.op",
                    "lastActivityAt": "2026-12-30T03:00:06Z",
                    "lastExecutionAt": "2026-12-30T03:00:06Z"
                }
            }).to_string()
        }
    }));
    let active_tags: Vec<String> = http_effects(&active_ev).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        active_tags,
        vec!["live_journal:task-active".to_string()],
        "SSE tool.completed for active task must only fetch its live_journal (no snapshot/runtime_status storm)"
    );
}
