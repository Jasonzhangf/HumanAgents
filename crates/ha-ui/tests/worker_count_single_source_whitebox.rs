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

#[test]
fn stale_projection_does_not_double_count_finished_task_when_tasks_version_advances() {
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
                "projection": {
                    "tasksVersion": 50,
                    "global": { "liveCount": 1, "waitingCount": 0, "activeProjectCount": 1 },
                    "projects": {
                        "proj-a": {
                            "liveCount": 1, "waitingCount": 0, "isBusy": true,
                            "reasoningTasks": [
                                { "agentKey": "proj-a:implicit", "taskId": "t-old", "title": "Old Task", "subagentRole": "worker" }
                            ]
                        }
                    },
                    "agents": {}
                },
                "activeTasks": [
                    {
                        "taskId": "t-old", "title": "Old Task", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "subagentRole": "worker", "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:00:01Z"
                    }
                ]
            }).to_string()
        }
    }));
    assert!(render_surface("c1").contains("1 Workers"));

    // Simulate a newer projectionless runtime_status landing at v55: t-old succeeded, t-new is running.
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 55,
                "tasksHasMore": true,
                "tasks": [
                    {
                        "taskId": "t-old", "title": "Old Task", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "subagentRole": "worker", "ownerEpoch": 2, "status": "succeeded", "runtimeStatus": "offline",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:00:10Z"
                    },
                    {
                        "taskId": "t-new", "title": "New Task", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "subagentRole": "worker", "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "createdAt": "2026-12-30T03:00:05Z", "updatedAt": "2026-12-30T03:00:10Z"
                    }
                ]
            }).to_string()
        }
    }));

    let c1 = render_surface("c1");
    assert!(
        c1.contains("1 Workers"),
        "stale v50 projection must NOT double-count succeeded t-old alongside running t-new at v55: {c1}"
    );
}

#[test]
fn non_self_source_tech_master_worker_belongs_to_shared_explicit_session() {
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
                    "hasLiveTask": false,
                    "acceptsExternalIngress": true,
                    "lastMessagePreview": "working",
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
                "tasksVersion": 70,
                "activeTasks": [
                    {
                        "taskId": "t-exp", "title": "Root Explicit", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:explicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:01:00Z"
                    },
                    {
                        "taskId": "t-tm-w", "title": "TM Child Worker", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:tech_master", "sessionId": "main",
                        "parentTaskId": "t-exp", "subagentRole": "worker",
                        "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "createdAt": "2026-12-30T03:00:01Z", "updatedAt": "2026-12-30T03:01:01Z"
                    }
                ]
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_session_subview", "subview": "workers" }
    }));

    let c2 = render_surface("c2");
    assert!(
        c2.contains("2 workers"),
        "shared explicit session row on non-self-source project must count its tech_master worker: {c2}"
    );
    assert!(
        !c2.contains("后台 +1"),
        "shared tech_master worker must NOT show as phantom 后台 +1: {c2}"
    );
    let c3 = render_surface("c3");
    assert!(
        c3.contains("TM Child Worker"),
        "right pane Workers tab must include shared tech_master worker: {c3}"
    );
}

#[test]
fn waiting_delegated_task_shows_wait_state_and_never_marks_session_completed() {
    seed_workspaces();
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "agent_sessions:proj-b:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "agentKey": "proj-b:explicit",
                "sessions": [{
                    "sessionId": "main",
                    "title": "Beta 主会话",
                    "isMain": true,
                    "hasLiveTask": false,
                    "acceptsExternalIngress": true,
                    "lastMessagePreview": "delegated",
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
                "tasksVersion": 80,
                "activeTasks": [
                    {
                        "taskId": "t-b-run", "title": "Beta Lead", "directive": "d",
                        "projectId": "proj-b", "agentKey": "proj-b:implicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:01:00Z"
                    }
                ]
            }).to_string()
        }
    }));
    // Delegated task pauses into Waiting/Idle while proj-a stays selected.
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 81,
                "activeTasks": [
                    {
                        "taskId": "t-b-run", "title": "Beta Lead", "directive": "d",
                        "projectId": "proj-b", "agentKey": "proj-b:implicit", "sessionId": "main",
                        "ownerEpoch": 2, "status": "waiting", "runtimeStatus": "idle",
                        "createdAt": "2026-12-30T03:00:00Z", "updatedAt": "2026-12-30T03:02:00Z"
                    }
                ]
            }).to_string()
        }
    }));

    let c2 = render_surface("c2");
    let proj_b_blk = c2
        .split(r#"<div class="proj-node "#)
        .find(|b| b.contains(r#"data-select-project="proj-b""#))
        .expect("proj-b block in sidebar");
    assert!(
        proj_b_blk.contains("后台待命 1")
            && !proj_b_blk.contains("等待 ")
            && !proj_b_blk.contains("dot wait"),
        "proj-b with waiting delegated task must show calm 后台待命 1 without yellow 等待 / dot wait: {proj_b_blk}"
    );
    assert!(
        !proj_b_blk.contains("已完成") && !proj_b_blk.contains("dot unread"),
        "proj-b with waiting delegated task must NOT show 已完成 / unread dot: {proj_b_blk}"
    );
}

#[test]
fn right_pane_waiting_parity_header_dot_status_pill_tab_dot_and_board_count() {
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
                    "title": "每日科技早晚报主会话",
                    "isMain": true,
                    "hasLiveTask": false,
                    "acceptsExternalIngress": true,
                    "lastMessagePreview": "waiting",
                    "updatedAt": "2026-12-30T09:50:00Z",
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
                "tasksVersion": 90,
                "projection": {
                    "tasksVersion": 90,
                    "global": { "liveCount": 0, "waitingCount": 2, "activeProjectCount": 0 },
                    "projects": {
                        "proj-a": { "liveCount": 0, "waitingCount": 2, "isBusy": false, "reasoningTasks": [] }
                    },
                    "agents": {}
                },
                "activeTasks": [
                    {
                        "taskId": "t-news-timer", "title": "恢复 Ego 后台采集并完成今晚真实预演", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "waiting", "runtimeStatus": "idle",
                        "waitingOnTimer": true, "semanticStage": "等待定时唤醒",
                        "planSteps": [{ "id": "s1", "title": "step 1", "status": "in_progress" }],
                        "createdAt": "2026-12-30T08:00:00Z", "updatedAt": "2026-12-30T09:50:00Z"
                    },
                    {
                        "taskId": "t-news-exp", "title": "核查 08:00 早报未出报并补交与修复", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:explicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "waiting", "runtimeStatus": "idle",
                        "planSteps": [{ "id": "s1", "title": "step 1", "status": "skipped" }],
                        "createdAt": "2026-12-30T07:00:00Z", "updatedAt": "2026-12-30T08:10:00Z"
                    },
                    {
                        "taskId": "t-news-done", "title": "已完成的旧任务", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:explicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "succeeded", "runtimeStatus": "offline",
                        "createdAt": "2026-12-29T07:00:00Z", "updatedAt": "2026-12-29T08:10:00Z"
                    }
                ]
            }).to_string()
        }
    }));

    let c2 = render_surface("c2");
    let proj_a_blk = c2
        .split(r#"<div class="proj-node "#)
        .find(|b| b.contains(r#"data-select-project="proj-a""#))
        .expect("proj-a block");
    assert!(
        proj_a_blk.contains("定时 1")
            && proj_a_blk.contains("后台待命 1")
            && !proj_a_blk.contains("等待 ")
            && !proj_a_blk.contains("dot wait")
            && !proj_a_blk.contains("已完成"),
        "left sidebar must separate 定时 1 and 后台待命 1 without yellow 等待 / dot wait or false 已完成: {proj_a_blk}"
    );

    let c3 = render_surface("c3");
    assert!(
        c3.contains(r#"data-live-tile-task="t-news-timer""#) && c3.contains(r#"data-live-tile-task="t-news-exp""#),
        "right pane waiting tasks must default to compact capsules until clicked: {c3}"
    );
    assert!(
        c3.contains("v2-live-breathe-dot is-wait"),
        "waiting capsules must render amber is-wait dot (not grey is-idle): {c3}"
    );
    assert!(
        c3.contains("等待定时唤醒"),
        "waiting capsule must render explicit semantic stage 等待定时唤醒: {c3}"
    );
    let interactive_tab = c3
        .split(r#"data-session-subview="interactive""#)
        .nth(1)
        .and_then(|s| s.split("</button>").next())
        .expect("interactive tab");
    assert!(
        interactive_tab.contains("dot wait") && !interactive_tab.contains("dot live"),
        "interactive tab dot must be dot wait when 0 running and 2 waiting: {interactive_tab}"
    );
    let board_tab = c3
        .split(r#"data-session-subview="board""#)
        .nth(1)
        .and_then(|s| s.split("</button>").next())
        .expect("board tab");
    assert!(
        board_tab.contains(r#"<span class="session-view-count">2</span>"#),
        "Board tab count must reflect active online tasks (2), not 0: {board_tab}"
    );
}

#[test]
fn waiting_card_and_capsule_render_wait_detail_countdown_and_clear_on_resume() {
    seed_workspaces();
    dispatch(json!({
        "cmd": "dispatch_action",
        "now_ms": 1798630800000i64,
        "action": {
            "act": "ingest_http_response",
            "tag": "agent_sessions:proj-a:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "agentKey": "proj-a:explicit",
                "sessions": [{
                    "sessionId": "main",
                    "title": "每日科技早晚报主会话",
                    "isMain": true,
                    "hasLiveTask": false,
                    "acceptsExternalIngress": true,
                    "lastMessagePreview": "waiting",
                    "updatedAt": "2026-12-30T09:50:00Z",
                    "archived": false
                }]
            }).to_string()
        }
    }));
    // 11:52:00Z is 12 minutes after 11:40:00Z (1798630800000 ms)
    dispatch(json!({
        "cmd": "dispatch_action",
        "now_ms": 1798630800000i64,
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 100,
                "projection": {
                    "tasksVersion": 100,
                    "global": { "liveCount": 0, "waitingCount": 2, "activeProjectCount": 0 },
                    "projects": {
                        "proj-a": { "liveCount": 0, "waitingCount": 2, "isBusy": false, "reasoningTasks": [] }
                    },
                    "agents": {}
                },
                "activeTasks": [
                    {
                        "taskId": "t-w-timer", "title": "恢复 Ego 后台采集", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "waiting", "runtimeStatus": "idle",
                        "waitingOnTimer": true,
                        "semanticStage": "等待定时唤醒",
                        "waitDetail": "定时唤醒：只读核对上海 19:45 自然晚报备稿",
                        "waitFireAt": "2026-12-30T11:52:00Z",
                        "createdAt": "2026-12-30T08:00:00Z", "updatedAt": "2026-12-30T09:50:00Z"
                    },
                    {
                        "taskId": "t-w-peer", "title": "核查 08:00 早报未出报", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:explicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "waiting", "runtimeStatus": "idle",
                        "semanticStage": "等待后台编排",
                        "waitDetail": "等待后台编排：恢复 Ego 后台采集（等待定时唤醒）",
                        "createdAt": "2026-12-30T07:00:00Z", "updatedAt": "2026-12-30T08:10:00Z"
                    }
                ]
            }).to_string()
        }
    }));

    let c3 = render_surface("c3");
    assert!(
        c3.contains(r#"data-live-tile-task="t-w-timer""#)
            && c3.contains("v2-live-capsule-pill")
            && c3.contains("只读核对上海 19:45 自然晚报备稿"),
        "waiting timer capsule must render waitDetail directly inside capsule pill: {c3}"
    );
    assert!(
        c3.contains("约 12 分钟后触发"),
        "waiting capsule for timer must render relative countdown: {c3}"
    );
    assert!(
        c3.contains("等待后台编排：恢复 Ego 后台采集"),
        "compact waiting capsule must show peer waitDetail: {c3}"
    );
    dispatch(json!({
        "cmd": "dispatch_action",
        "now_ms": 1798630800000i64,
        "action": { "act": "toggle_fold", "fold_key": "live_tile:t-w-timer" }
    }));
    let c3_expanded = render_surface("c3");
    assert!(
        c3_expanded.contains(r#"class="v2-live-wait-banner""#)
            && c3_expanded.contains("只读核对上海 19:45 自然晚报备稿")
            && c3_expanded.contains("约 12 分钟后触发")
            && c3_expanded.contains("收起 ▴"),
        "expanded Tier 2 waiting card must render v2-live-wait-banner, countdown, and 收起 ▴: {c3_expanded}"
    );

    // Transition to running -> stale waitDetail/waitFireAt must clear!
    dispatch(json!({
        "cmd": "dispatch_action",
        "now_ms": 1798631521000i64,
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 101,
                "projection": {
                    "tasksVersion": 101,
                    "global": { "liveCount": 1, "waitingCount": 1, "activeProjectCount": 1 },
                    "projects": {
                        "proj-a": { "liveCount": 1, "waitingCount": 1, "isBusy": true, "reasoningTasks": ["t-w-timer"] }
                    },
                    "agents": {}
                },
                "activeTasks": [
                    {
                        "taskId": "t-w-timer", "title": "恢复 Ego 后台采集", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:implicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "running", "runtimeStatus": "busy",
                        "waitingOnTimer": false,
                        "semanticStage": "执行中",
                        "createdAt": "2026-12-30T08:00:00Z", "updatedAt": "2026-12-30T11:52:01Z"
                    },
                    {
                        "taskId": "t-w-peer", "title": "核查 08:00 早报未出报", "directive": "d",
                        "projectId": "proj-a", "agentKey": "proj-a:explicit", "sessionId": "main",
                        "ownerEpoch": 1, "status": "waiting", "runtimeStatus": "idle",
                        "semanticStage": "等待后台编排",
                        "waitDetail": "等待后台编排：恢复 Ego 后台采集（执行中）",
                        "createdAt": "2026-12-30T07:00:00Z", "updatedAt": "2026-12-30T11:52:01Z"
                    }
                ]
            }).to_string()
        }
    }));
    let c3_after = render_surface("c3");
    assert!(
        !c3_after.contains(r#"data-wait-task="t-w-timer""#),
        "running task must clear stale wait banner: {c3_after}"
    );
}

#[test]
fn refresh_live_state_resets_tasks_version_and_projection_after_daemon_restart() {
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
                    "title": "Alpha 主会话",
                    "isMain": true,
                    "hasLiveTask": false,
                    "acceptsExternalIngress": true,
                    "lastMessagePreview": "ok",
                    "updatedAt": "2026-12-30T13:00:00Z",
                    "archived": false
                }]
            }).to_string()
        }
    }));

    // Pre-restart snapshot at high watermark (5000) with 0 running tasks.
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 5000,
                "projection": {
                    "tasksVersion": 5000,
                    "global": { "liveCount": 0, "waitingCount": 1, "activeProjectCount": 0 },
                    "projects": {
                        "proj-a": { "liveCount": 0, "waitingCount": 1, "isBusy": false, "reasoningTasks": [] }
                    },
                    "agents": {}
                },
                "activeTasks": [{
                    "taskId": "t-run",
                    "title": "Worker A",
                    "directive": "d",
                    "projectId": "proj-a",
                    "agentKey": "proj-a:implicit",
                    "subagentRole": "worker",
                    "sessionId": "main",
                    "ownerEpoch": 1,
                    "status": "waiting",
                    "runtimeStatus": "idle",
                    "createdAt": "2026-12-30T12:00:00Z",
                    "updatedAt": "2026-12-30T13:00:00Z"
                }]
            }).to_string()
        }
    }));

    // Simulate daemon restart / bootChanged -> refresh_live_state, followed by lower post-restart tasksVersion=10.
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "refresh_live_state" }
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
                "tasksVersion": 10,
                "projection": {
                    "tasksVersion": 10,
                    "global": { "liveCount": 1, "waitingCount": 0, "activeProjectCount": 1 },
                    "projects": {
                        "proj-a": {
                            "liveCount": 1,
                            "waitingCount": 0,
                            "isBusy": true,
                            "reasoningTasks": [{
                                "agentKey": "proj-a:implicit",
                                "taskId": "t-run",
                                "title": "Worker A",
                                "subagentRole": "worker"
                            }]
                        }
                    },
                    "agents": {}
                },
                "activeTasks": [{
                    "taskId": "t-run",
                    "title": "Worker A",
                    "directive": "d",
                    "projectId": "proj-a",
                    "agentKey": "proj-a:implicit",
                    "subagentRole": "worker",
                    "sessionId": "main",
                    "ownerEpoch": 2,
                    "status": "running",
                    "runtimeStatus": "busy",
                    "semanticStage": "运行中",
                    "createdAt": "2026-12-30T12:00:00Z",
                    "updatedAt": "2026-12-30T13:15:00Z"
                }]
            }).to_string()
        }
    }));

    let c1 = render_surface("c1");
    assert!(
        c1.contains("1 Workers") && !c1.contains("待执行"),
        "top bar must show 1 Workers after post-restart refresh, not 待执行: {c1}"
    );
    let c2 = render_surface("c2");
    let proj_a_blk = c2
        .split(r#"<div class="proj-node "#)
        .find(|b| b.contains(r#"data-select-project="proj-a""#))
        .expect("proj-a block");
    assert!(
        proj_a_blk.contains("1 worker"),
        "left sidebar must restore 1 worker after post-restart refresh: {proj_a_blk}"
    );
    let c3 = render_surface("c3");
    assert!(
        c3.contains("v2-live-tile v2-live-capsule-row is-live")
            && !c3.contains(r#"data-live-tile-task="t-run""#) == false,
        "running worker must render as green is-live capsule after post-restart refresh: {c3}"
    );
    assert!(
        !c3.contains(r#"v2-live-inline-status is-wait">运行中<"#),
        "must NEVER render contradictory orange 运行中 waiting badge: {c3}"
    );
}

#[test]
fn hydrated_waiting_session_does_not_show_phantom_running_in_left_sidebar() {
    seed_workspaces();
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "agent_sessions:proj-b:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "agentKey": "proj-b:explicit",
                "sessions": [{
                    "sessionId": "main",
                    "title": "Beta 主会话",
                    "isMain": true,
                    "hasLiveTask": true,
                    "acceptsExternalIngress": true,
                    "lastMessagePreview": "reviewing",
                    "updatedAt": "2026-12-30T13:10:00Z",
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
                "tasksVersion": 20,
                "projection": {
                    "tasksVersion": 20,
                    "global": { "liveCount": 0, "waitingCount": 1, "activeProjectCount": 0 },
                    "projects": {
                        "proj-b": { "liveCount": 0, "waitingCount": 1, "isBusy": false, "reasoningTasks": [] }
                    },
                    "agents": {}
                },
                "activeTasks": [{
                    "taskId": "t-b-review",
                    "title": "等待审查",
                    "directive": "d",
                    "projectId": "proj-b",
                    "agentKey": "proj-b:implicit",
                    "sessionId": "main",
                    "ownerEpoch": 1,
                    "status": "ready_for_review",
                    "runtimeStatus": "idle",
                    "createdAt": "2026-12-30T12:00:00Z",
                    "updatedAt": "2026-12-30T13:10:00Z"
                }]
            }).to_string()
        }
    }));

    let c2 = render_surface("c2");
    let proj_b_blk = c2
        .split(r#"<div class="proj-node "#)
        .find(|b| b.contains(r#"data-select-project="proj-b""#))
        .expect("proj-b block");
    assert!(
        !proj_b_blk.contains("运行中")
            && !proj_b_blk.contains("等待 ")
            && !proj_b_blk.contains("dot wait"),
        "hydrated ready_for_review session with stale hasLiveTask=true must NOT show phantom 运行中 or 等待: {proj_b_blk}"
    );
}
