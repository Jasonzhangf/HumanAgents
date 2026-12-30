//! Whitebox test for 3-tier progressive disclosure concurrent-task capsule pills.
//! Tier 1 (default collapsed): flat rounded capsule pill with progress fill, %, and live activity.
//! Tier 2 (click 1: `live_tile:<tid>`): expanded card with plan checklist (steps still collapsed).
//! Tier 3 (click 2: `live_stream:<tid>`): expanded step breakdown inside the card.
//! Collapse back (`live_tile:<tid>`): returns cleanly to Tier 1 capsule pill.

use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call_abi(payload: Value) -> Value {
    let raw = dispatch_ui_command_json(&payload.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

#[test]
fn concurrent_task_capsule_supports_three_tier_progressive_disclosure() {
    assert_eq!(
        call_abi(json!({
            "cmd": "boot",
            "viewport_width_px": 1440,
            "form_factor": "desktop",
            "live_sync": true
        }))["ok"],
        true
    );

    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "globalProjects": [{
                    "id": "global",
                    "name": "全局总控",
                    "agents": [{ "key": "global:ceo", "role": "ceo", "name": "CEO" }]
                }],
                "workspaces": [{
                    "id": "ws-ha",
                    "name": "humanagent",
                    "cwd": "/srv/humanagent",
                    "projects": [{
                        "id": "proj-ha",
                        "name": "humanagent",
                        "cwd": "/srv/humanagent",
                        "agents": [
                            { "key": "proj-ha:explicit", "role": "explicit", "name": "交互" },
                            { "key": "proj-ha:implicit", "role": "implicit", "name": "后台编排" }
                        ]
                    }]
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-ha" }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:proj-ha:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "messages": [
                    { "seq": 1, "kind": "chat.message", "data": { "role": "user", "content": "并发重构" } },
                    { "seq": 2, "kind": "chat.message", "data": { "role": "assistant", "content": "已派发子任务并行处理。" } }
                ],
                "hasMoreBefore": false
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasks": [{
                    "taskId": "task-capsule-1",
                    "projectId": "proj-ha",
                    "agentKey": "proj-ha:implicit",
                    "currentOwner": "proj-ha:implicit",
                    "sessionId": "main",
                    "title": "迁移 Direct 协议路径",
                    "status": "running",
                    "stage": "executing",
                    "createdAt": "2026-12-29T06:00:00Z",
                    "updatedAt": "2026-12-29T08:00:00Z",
                    "planSteps": [
                        { "id": "s1", "title": "盘点入口", "status": "done" },
                        { "id": "s2", "title": "更新渲染", "status": "in_progress" },
                        { "id": "s3", "title": "补充测试", "status": "pending" },
                        { "id": "s4", "title": "发布验收", "status": "pending" }
                    ]
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:task-capsule-1",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "task": {
                    "taskId": "task-capsule-1",
                    "projectId": "proj-ha",
                    "agentKey": "proj-ha:implicit",
                    "currentOwner": "proj-ha:implicit",
                    "sessionId": "main",
                    "title": "迁移 Direct 协议路径",
                    "status": "running",
                    "stage": "executing",
                    "createdAt": "2026-12-29T06:00:00Z",
                    "updatedAt": "2026-12-29T08:00:00Z"
                },
                "journal": [
                    {
                        "seq": 10,
                        "kind": "tool.call",
                        "ts": "2026-12-29T08:00:01Z",
                        "data": {
                            "callId": "tc-1",
                            "name": "read_file",
                            "arguments": { "path": "borderless_stream_chip.rs" }
                        }
                    }
                ]
            }).to_string()
        }
    }));

    // Tier 1: Collapsed compact capsule pill (default)
    let tier1 = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        tier1.contains("v2-live-capsule-pill"),
        "Tier 1 must render capsule pill: {tier1}"
    );
    assert!(
        tier1.contains("v2-live-capsule-fill") && tier1.contains("width:33%"),
        "Tier 1 must render 33% fill ((1*100 + 1*35)/4 = 33): {tier1}"
    );
    assert!(
        tier1.contains(">33%<"),
        "Tier 1 must show 33% progress label: {tier1}"
    );
    assert!(
        tier1.contains("v2-live-capsule-activity") && tier1.contains("borderless_stream_chip.rs"),
        "Tier 1 must display current activity in capsule row: {tier1}"
    );
    assert!(
        !tier1.contains("v2-live-plan-list") && !tier1.contains("v2-live-stream-steps"),
        "Tier 1 must keep plan list and step breakdown collapsed"
    );

    // Tier 2: Click 1 -> Expand capsule to card (plan visible, step breakdown still collapsed)
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:task-capsule-1" }
    }));
    let tier2 = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        tier2.contains(r#"data-live-turn-task="task-capsule-1""#),
        "Tier 2 must expand to inline card"
    );
    assert!(
        tier2.contains("v2-live-plan-list") && tier2.contains("v2-live-inline-collapse"),
        "Tier 2 must show plan list and collapse button"
    );
    assert!(
        !tier2.contains("v2-live-stream-steps"),
        "Tier 2 must keep detailed step breakdown collapsed until second click"
    );

    // Tier 3: Click 2 -> Expand detailed step breakdown inside the card
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_stream:task-capsule-1" }
    }));
    let tier3 = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        tier3.contains("v2-live-stream-steps"),
        "Tier 3 must expand detailed step breakdown"
    );

    // Collapse back to Tier 1 capsule pill
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:task-capsule-1" }
    }));
    let collapsed = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        collapsed.contains("v2-live-capsule-pill") && !collapsed.contains("v2-live-stream-steps"),
        "Collapsing from Tier 3 must return cleanly to Tier 1 capsule pill"
    );
}
