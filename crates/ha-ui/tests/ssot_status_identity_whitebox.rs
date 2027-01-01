//! Whitebox tests enforcing Single-Entry / Single-Exit (SSOT) Agent vs Task status
//! and interactive session identity boundaries (`BUG-proj-787818a8-0240`).

use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call_abi(payload: Value) -> Value {
    let raw = dispatch_ui_command_json(&payload.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

#[test]
fn waiting_interactive_task_is_idle_never_self_duplicated_as_capsule_and_counts_match_working() {
    let boot = call_abi(json!({
        "cmd": "boot",
        "viewport_width_px": 1440,
        "form_factor": "desktop",
        "live_sync": true,
        "bootstrap": {
            "platform": "desktop",
            "hostMode": "remote",
            "endpoint": "http://127.0.0.1:10086"
        }
    }));
    assert_eq!(boot["ok"], true, "boot failed: {boot}");
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_debug_mode", "on": true }
    }));

    let ws_body = json!({
        "globalProjects": [{
            "id": "global",
            "name": "全局总控",
            "agents": [{ "key": "global:ceo", "role": "ceo", "name": "CEO" }]
        }],
        "workspaces": [{
            "id": "ws-fc",
            "name": "FIClash",
            "cwd": "/srv/ficlash",
            "projects": [{
                "id": "proj-fc",
                "name": "FIClash",
                "cwd": "/srv/ficlash",
                "agents": [
                    { "key": "proj-fc:explicit", "role": "explicit", "name": "交互" },
                    { "key": "proj-fc:implicit", "role": "implicit", "name": "后台编排" }
                ]
            }]
        }]
    });
    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "ingest_http_response",
                "tag": "workspaces",
                "status_code": 200,
                "content_type": "application/json",
                "body": ws_body.to_string()
            }
        }))["ok"],
        true
    );
    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": { "act": "select_project", "project_id": "proj-fc" }
        }))["ok"],
        true
    );
    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "ingest_http_response",
                "tag": "chat:proj-fc:explicit",
                "status_code": 200,
                "content_type": "application/json",
                "body": json!({
                    "messages": [
                        { "seq": 1, "kind": "chat.message", "data": { "role": "user", "content": "核实 Native 身份" } },
                        { "seq": 2, "kind": "chat.message", "data": { "role": "assistant", "content": "已交由后台编排继续推进。" } }
                    ],
                    "hasMoreBefore": false
                }).to_string()
            }
        }))["ok"],
        true
    );

    let runtime_body = json!({
        "tasksVersion": 10,
        "statusProjection": {
            "tasksVersion": 10,
            "global": { "activeCount": 1, "waitingCount": 1 },
            "projects": {
                "proj-fc": {
                    "activeCount": 1,
                    "waitingCount": 1,
                    "reasoningTasks": [
                        { "taskId": "task-leader-run", "agentKey": "proj-fc:implicit", "title": "续接 Native 完整重写" }
                    ]
                }
            },
            "agents": {
                "proj-fc:explicit": { "status": "idle", "activeCount": 0, "waitingCount": 1 },
                "proj-fc:implicit": { "status": "busy", "activeCount": 1, "waitingCount": 0 }
            }
        },
        "tasks": [
            {
                "taskId": "task-explicit-wait",
                "title": "撤回VPN完成结论",
                "status": "waiting",
                "stage": "executing",
                "projectId": "proj-fc",
                "agentKey": "proj-fc:explicit",
                "currentOwner": "proj-fc:explicit",
                "sessionId": "main",
                "ownerEpoch": 2,
                "turnCount": 10,
                "createdAt": "2026-12-30T10:00:00Z",
                "updatedAt": "2026-12-30T12:47:00Z"
            },
            {
                "taskId": "task-leader-run",
                "title": "续接 Native 完整重写",
                "status": "running",
                "stage": "executing",
                "projectId": "proj-fc",
                "agentKey": "proj-fc:implicit",
                "currentOwner": "proj-fc:implicit",
                "sessionId": "main",
                "ownerEpoch": 2,
                "turnCount": 12,
                "createdAt": "2026-12-30T10:00:00Z",
                "updatedAt": "2026-12-30T12:50:00Z"
            }
        ],
        "taskLiveTelemetry": {
            "task-explicit-wait": {
                "semanticStage": "等待后台编排",
                "waitDetail": "等待后台编排：续接 Native 完整重写",
                "lastRequestInputTokens": 158900
            }
        }
    });
    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "ingest_http_response",
                "tag": "runtime_status",
                "status_code": 200,
                "content_type": "application/json",
                "body": runtime_body.to_string()
            }
        }))["ok"],
        true
    );

    let c3 = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();

    assert!(
        !c3.contains(r#"data-live-tile-task="task-explicit-wait""#),
        "waiting interactive session task must NOT self-duplicate as a bottom [交互] capsule: {c3}"
    );
    assert!(
        !c3.contains("等待中（") && !c3.contains("等待 1 个任务"),
        "bottom live dock must NOT treat waiting task state as active agent waiting state: {c3}"
    );
    assert!(
        c3.contains(r#"data-live-tile-task="task-leader-run""#),
        "actually running background Leader must still appear as compact capsule: {c3}"
    );
    assert!(
        c3.contains(r#"data-session-subview="board""#)
            && !c3.contains(r#"data-session-subview="workers""#)
            && !c3.contains(r#"data-session-subview="orchestrator""#),
        "top session view tabs must collapse to interactive + Board: {c3}"
    );
}
