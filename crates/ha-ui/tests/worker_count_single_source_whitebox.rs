use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

fn http_effect_tags(res: &Value) -> Vec<String> {
    res["payload"]["httpEffects"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|ef| ef["tag"].as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn seed_workspaces() {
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
                        "name": "Alpha",
                        "cwd": "/srv/a",
                        "projects": [{
                            "id": "proj-a",
                            "name": "Alpha",
                            "cwd": "/srv/a",
                            "agents": [{ "key": "proj-a:explicit", "role": "explicit", "name": "交互" }]
                        }]
                    },
                    {
                        "id": "ws-b",
                        "name": "Beta",
                        "cwd": "/srv/b",
                        "projects": [{
                            "id": "proj-b",
                            "name": "Beta",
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
}

fn render_surface(surface: &str) -> String {
    let res = dispatch(json!({ "cmd": "render_surface", "surface": surface }));
    assert_eq!(res["ok"], true, "render_surface({surface}) failed: {res}");
    res["payload"]["html"].as_str().unwrap_or("").to_string()
}

#[test]
fn authoritative_projection_supersedes_incomplete_active_tasks_across_all_surfaces() {
    seed_workspaces();
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 200,
                "projection": {
                    "tasksVersion": 200,
                    "global": { "liveCount": 3, "waitingCount": 0, "activeProjectCount": 1 },
                    "projects": {
                        "proj-a": {
                            "liveCount": 3,
                            "waitingCount": 0,
                            "isBusy": true,
                            "reasoningTasks": [
                                { "agentKey": "proj-a:implicit", "taskId": "t-1", "title": "W1", "subagentRole": "worker" },
                                { "agentKey": "proj-a:implicit", "taskId": "t-2", "title": "W2", "subagentRole": "worker" },
                                { "agentKey": "proj-a:implicit", "taskId": "t-hidden", "title": "Hidden worker", "subagentRole": "worker" }
                            ]
                        }
                    },
                    "agents": {
                        "proj-a:implicit": {
                            "liveCount": 3,
                            "reasoningCount": 3,
                            "waitingCount": 0,
                            "runtimeStatus": "busy",
                            "activeTaskIds": ["t-1", "t-2", "t-hidden"]
                        }
                    }
                },
                "activeTasks": [
                    {
                        "taskId": "t-1", "title": "W1", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "subagentRole": "worker", "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:00:01Z"
                    },
                    {
                        "taskId": "t-2", "title": "W2", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "subagentRole": "worker", "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:00:01Z"
                    }
                ]
            }).to_string()
        }
    }));

    let c1 = render_surface("c1");
    let c2 = render_surface("c2");
    assert!(
        c1.contains("3 Workers"),
        "topbar must show authoritative 3 Workers: {c1}"
    );
    assert!(
        c2.contains("后台 +1") || c2.contains("3 workers"),
        "sidebar must account for authoritative worker absent from activeTasks: {c2}"
    );

    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_preview", "kind": "global_workers", "target": "" }
    }));
    let drawer_c1 = render_surface("c1");
    assert!(
        drawer_c1.contains("Hidden worker"),
        "global workers drawer must list authoritative worker absent from activeTasks"
    );
}

#[test]
fn sse_projection_updates_counts_in_realtime_and_blocks_stale_http_rollback() {
    seed_workspaces();
    let initial = json!({
        "ok": true,
        "tasksVersion": 100,
        "projection": {
            "tasksVersion": 100,
            "global": { "liveCount": 1, "waitingCount": 0, "activeProjectCount": 1 },
            "projects": {
                "proj-a": {
                    "liveCount": 1, "waitingCount": 0, "isBusy": true,
                    "reasoningTasks": [
                        { "agentKey": "proj-a:implicit", "taskId": "t-1", "title": "W1", "subagentRole": "worker" }
                    ]
                }
            },
            "agents": {}
        },
        "activeTasks": [
            {
                "taskId": "t-1", "title": "W1", "directive": "d",
                "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                "subagentRole": "worker", "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:00:01Z"
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": initial.to_string()
        }
    }));
    assert!(render_surface("c1").contains("1 Workers"));

    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 201,
            "data_json": json!({
                "seq": 201,
                "kind": "task.started",
                "data": {
                    "taskId": "t-2",
                    "tasksVersion": 101,
                    "projection": {
                        "tasksVersion": 101,
                        "global": { "liveCount": 2, "waitingCount": 0, "activeProjectCount": 2 },
                        "projects": {
                            "proj-a": {
                                "liveCount": 1, "waitingCount": 0, "isBusy": true,
                                "reasoningTasks": [
                                    { "agentKey": "proj-a:implicit", "taskId": "t-1", "title": "W1", "subagentRole": "worker" }
                                ]
                            },
                            "proj-b": {
                                "liveCount": 1, "waitingCount": 0, "isBusy": true,
                                "reasoningTasks": [
                                    { "agentKey": "proj-b:implicit", "taskId": "t-2", "title": "W2 Beta", "subagentRole": "worker" }
                                ]
                            }
                        },
                        "agents": {}
                    }
                }
            }).to_string()
        }
    }));
    assert!(
        render_surface("c1").contains("2 Workers"),
        "SSE task.started projection must immediately update topbar to 2 Workers"
    );

    // Slow stale HTTP snapshot (version 100) must not roll back projection (101).
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": initial.to_string()
        }
    }));
    assert!(
        render_surface("c1").contains("2 Workers"),
        "stale HTTP snapshot must not roll back newer SSE projection"
    );
}

#[test]
fn inline_running_task_without_runtime_status_clears_stale_idle_poison() {
    seed_workspaces();
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 10,
                "activeTasks": [
                    {
                        "taskId": "t-wake", "title": "Wake", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "subagentRole": "worker", "ownerEpoch": 1, "status": "waiting", "runtimeStatus": "idle",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:00:00Z"
                    }
                ]
            }).to_string()
        }
    }));
    assert!(!render_surface("c1").contains("1 Workers"));

    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 11,
            "data_json": json!({
                "seq": 11,
                "kind": "task.updated",
                "tasksVersion": 11,
                "task": {
                    "taskId": "t-wake", "title": "Wake", "directive": "d",
                    "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                    "subagentRole": "worker", "ownerEpoch": 1, "status": "running",
                    "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:00:02Z"
                }
            }).to_string()
        }
    }));
    assert!(
        render_surface("c1").contains("1 Workers"),
        "stale Idle must be cleared when inline SSE promotes task to running without runtimeStatus"
    );
}

#[test]
fn activity_event_for_stuck_idle_task_queues_snapshot_while_working_task_stays_quiet() {
    seed_workspaces();
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 50,
                "activeTasks": [
                    {
                        "taskId": "t-stuck", "title": "Stuck", "directive": "d",
                        "projectId": "proj-b", "agentKey": "proj-b:implicit", "sessionId": "main",
                        "subagentRole": "worker", "ownerEpoch": 1, "status": "waiting", "runtimeStatus": "idle",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:00:00Z"
                    }
                ]
            }).to_string()
        }
    }));
    let ev = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 51,
            "data_json": json!({
                "seq": 51,
                "kind": "tool.started",
                "data": { "taskId": "t-stuck" }
            }).to_string()
        }
    }));
    let tags = http_effect_tags(&ev);
    assert!(
        tags.iter().any(|t| t == "state_snapshot"),
        "tool.started on a task stuck in waiting/Idle must self-heal via state_snapshot, got: {tags:?}"
    );
}

#[test]
fn session_with_pending_approval_and_running_worker_renders_both_badges() {
    seed_workspaces();
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "agent_sessions:proj-a:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "agentKey": "proj-a:explicit",
                "sessions": [{
                    "sessionId": "main",
                    "title": "主会话",
                    "isMain": true,
                    "hasLiveTask": true,
                    "acceptsExternalIngress": true,
                    "lastMessagePreview": "busy",
                    "updatedAt": "2026-12-30T03:10:00Z",
                    "archived": false
                }]
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 60,
                "activeTasks": [
                    {
                        "taskId": "t-main-w", "title": "Main Worker", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "subagentRole": "worker", "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:01:00Z"
                    },
                    {
                        "taskId": "t-main-ap", "title": "Approve Me", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:explicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "waiting", "runtimeStatus": "idle",
                        "pendingApproval": { "id": "ap-1", "kind": "permission", "reason": "need ok", "requiresHuman": true },
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:02:00Z"
                    }
                ]
            }).to_string()
        }
    }));
    let c2 = render_surface("c2");
    assert!(
        c2.contains("1 待审批") && c2.contains("1 worker"),
        "session with pending approval AND running worker must render BOTH badges: {c2}"
    );
    assert!(
        !c2.contains("后台 +1"),
        "when the running worker is rendered on the main session row, header must NOT duplicate it as 后台 +1: {c2}"
    );
}
