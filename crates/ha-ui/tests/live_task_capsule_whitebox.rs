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
        tier1.contains("v2-live-capsule-fill") && tier1.contains("width:25%"),
        "Tier 1 must render exact 25% fill (1*100/4 = 25): {tier1}"
    );
    assert!(
        tier1.contains(">25%<"),
        "Tier 1 must show exact 25% progress label: {tier1}"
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

    // Exact scale checks: 1/5 -> 20%, 0/5 -> 0%, no plan -> width:0% (no synthetic fill).
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasks": [
                    {
                        "taskId": "task-one-of-five",
                        "projectId": "proj-ha",
                        "agentKey": "proj-ha:implicit",
                        "currentOwner": "proj-ha:implicit",
                        "sessionId": "main",
                        "title": "五步完成一步",
                        "status": "running",
                        "stage": "executing",
                        "createdAt": "2026-12-29T06:00:00Z",
                        "updatedAt": "2026-12-29T08:01:00Z",
                        "planSteps": [
                            { "id": "p1", "title": "步骤1", "status": "done" },
                            { "id": "p2", "title": "步骤2", "status": "in_progress" },
                            { "id": "p3", "title": "步骤3", "status": "pending" },
                            { "id": "p4", "title": "步骤4", "status": "pending" },
                            { "id": "p5", "title": "步骤5", "status": "pending" }
                        ]
                    },
                    {
                        "taskId": "task-zero-of-five",
                        "projectId": "proj-ha",
                        "agentKey": "proj-ha:implicit",
                        "currentOwner": "proj-ha:implicit",
                        "sessionId": "main",
                        "title": "五步未完成",
                        "status": "running",
                        "stage": "executing",
                        "createdAt": "2026-12-29T06:00:00Z",
                        "updatedAt": "2026-12-29T08:02:00Z",
                        "planSteps": [
                            { "id": "z1", "title": "步骤1", "status": "in_progress" },
                            { "id": "z2", "title": "步骤2", "status": "pending" },
                            { "id": "z3", "title": "步骤3", "status": "pending" },
                            { "id": "z4", "title": "步骤4", "status": "pending" },
                            { "id": "z5", "title": "步骤5", "status": "pending" }
                        ]
                    },
                    {
                        "taskId": "task-no-plan",
                        "projectId": "proj-ha",
                        "agentKey": "proj-ha:implicit",
                        "currentOwner": "proj-ha:implicit",
                        "sessionId": "main",
                        "title": "无计划任务",
                        "status": "running",
                        "stage": "executing",
                        "createdAt": "2026-12-29T06:00:00Z",
                        "updatedAt": "2026-12-29T08:03:00Z"
                    }
                ]
            }).to_string()
        }
    }));
    let scale_html = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        scale_html.contains("width:20%") && scale_html.contains(">20%<"),
        "1 done out of 5 must render exact 20%: {scale_html}"
    );
    assert!(
        scale_html.contains("width:0%") && scale_html.contains(">0%<"),
        "0 done out of 5 must render exact 0% without 5% floor: {scale_html}"
    );
    let no_plan_pos = scale_html
        .find(r#"data-live-tile-task="task-no-plan""#)
        .expect("no-plan capsule present");
    let no_plan_start = scale_html[..no_plan_pos]
        .rfind("<button")
        .expect("no-plan capsule button start");
    let no_plan_end = no_plan_pos
        + scale_html[no_plan_pos..]
            .find("</button>")
            .expect("no-plan capsule button end");
    let no_plan_slice = &scale_html[no_plan_start..no_plan_end];
    assert!(
        no_plan_slice.contains("width:0%"),
        "no-plan task must NOT render fake step_count*12 fill bar: {no_plan_slice}"
    );
}

#[test]
fn memory_agent_renders_as_orange_capsule_alongside_expanded_foreground_explicit_task() {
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
                    { "seq": 1, "kind": "chat.message", "data": { "role": "user", "content": "继续主线" } },
                    { "seq": 2, "kind": "chat.message", "data": { "role": "assistant", "content": "正在处理主线任务。" } }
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
                "tasks": [
                    {
                        "taskId": "task-fg-explicit",
                        "projectId": "proj-ha",
                        "agentKey": "proj-ha:explicit",
                        "currentOwner": "proj-ha:explicit",
                        "sessionId": "main",
                        "title": "前台交互主线任务",
                        "status": "running",
                        "stage": "executing",
                        "createdAt": "2026-12-30T01:00:00Z",
                        "updatedAt": "2026-12-30T01:10:00Z",
                        "planSteps": [
                            { "id": "f1", "title": "定位问题", "status": "done" },
                            { "id": "f2", "title": "修复主干", "status": "in_progress" }
                        ]
                    },
                    {
                        "taskId": "task-mem-blocked",
                        "projectId": "proj-ha",
                        "agentKey": "global:memory",
                        "currentOwner": "proj-ha:explicit",
                        "creatorId": "global:memory",
                        "title": "[用户情绪与纠偏即时复盘] 阻塞样本",
                        "status": "blocked",
                        "stage": "blocked_escalated",
                        "createdAt": "2026-12-30T01:05:00Z",
                        "updatedAt": "2026-12-30T01:11:00Z"
                    },
                    {
                        "taskId": "task-mem-running",
                        "projectId": "proj-ha",
                        "agentKey": "global:memory",
                        "currentOwner": "global:memory",
                        "creatorId": "global:memory",
                        "title": "[记忆复盘] 进度样本",
                        "status": "running",
                        "stage": "executing",
                        "createdAt": "2026-12-30T01:06:00Z",
                        "updatedAt": "2026-12-30T01:12:00Z",
                        "planSteps": [
                            { "id": "m1", "title": "读取轨迹", "status": "done" },
                            { "id": "m2", "title": "归因分析", "status": "done" },
                            { "id": "m3", "title": "对比证据", "status": "in_progress" },
                            { "id": "m4", "title": "提炼规则", "status": "pending" },
                            { "id": "m5", "title": "落盘汇报", "status": "pending" }
                        ]
                    }
                ]
            }).to_string()
        }
    }));

    let html = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();

    // Foreground interactive explicit task stays expanded inline.
    assert!(
        html.contains(r#"data-live-turn-task="task-fg-explicit""#),
        "foreground explicit task must stay expanded: {html}"
    );
    assert!(
        html.contains("v2-live-plan-list"),
        "foreground explicit task must show its expanded plan list: {html}"
    );

    // Both blocked handed-off memory task and running unhanded memory task render as orange capsules.
    assert!(
        html.contains(r#"class="v2-live-tile-dock" data-live-tile-dock="bottom""#),
        "capsule dock must still render alongside running foreground explicit task: {html}"
    );
    assert!(
        !html.contains(r#"data-live-turn-task="task-mem-blocked""#)
            && !html.contains(r#"data-live-turn-task="task-mem-running""#),
        "memory tasks must NOT auto-expand inline: {html}"
    );
    let blocked_pos = html
        .find(r#"data-live-tile-task="task-mem-blocked""#)
        .expect("blocked memory task must render as capsule");
    let blocked_start = html[..blocked_pos]
        .rfind("<button")
        .expect("blocked capsule button start");
    let blocked_end = blocked_pos
        + html[blocked_pos..]
            .find("</button>")
            .expect("blocked capsule button end");
    let blocked_slice = &html[blocked_start..blocked_end];
    assert!(
        blocked_slice.contains("v2-live-capsule-row is-memory"),
        "blocked memory task must use is-memory capsule class: {blocked_slice}"
    );
    assert!(
        blocked_slice.contains("v2-live-breathe-dot is-memory"),
        "blocked memory task must use orange memory dot: {blocked_slice}"
    );

    let running_pos = html
        .find(r#"data-live-tile-task="task-mem-running""#)
        .expect("running global:memory task must render as capsule before handoff");
    let running_start = html[..running_pos]
        .rfind("<button")
        .expect("running capsule button start");
    let running_end = running_pos
        + html[running_pos..]
            .find("</button>")
            .expect("running capsule button end");
    let running_slice = &html[running_start..running_end];
    assert!(
        running_slice.contains("v2-live-capsule-row is-memory"),
        "running memory task must use is-memory capsule class: {running_slice}"
    );
    assert!(
        running_slice.contains("v2-live-breathe-dot is-memory")
            && running_slice.contains("width:40%")
            && running_slice.contains(">40%<"),
        "running memory task must show orange dot and exact 40% progress (2*100/5): {running_slice}"
    );

    // Click orange memory capsule -> expands to Tier 2; click collapse -> returns to Tier 1 orange capsule.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:task-mem-running" }
    }));
    let expanded = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        expanded.contains(r#"data-live-turn-task="task-mem-running""#)
            && expanded.contains("v2-live-inline-collapse"),
        "clicking memory capsule must expand to Tier 2 card: {expanded}"
    );

    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:task-mem-running" }
    }));
    let collapsed = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        collapsed.contains(r#"data-live-tile-task="task-mem-running""#)
            && !collapsed.contains(r#"data-live-turn-task="task-mem-running""#),
        "collapsing memory card must return to Tier 1 orange capsule: {collapsed}"
    );
}

#[test]
fn sse_nested_tasks_version_prevents_plan_row_jitter_from_stale_polls_and_events() {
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
                    "id": "ws-plan",
                    "name": "planproj",
                    "cwd": "/srv/planproj",
                    "projects": [{
                        "id": "proj-plan",
                        "name": "planproj",
                        "cwd": "/srv/planproj",
                        "agents": [
                            { "key": "proj-plan:explicit", "role": "explicit", "name": "交互" }
                        ]
                    }]
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-plan" }
    }));

    // SSE task.updated carries nested data.tasksVersion = 200 and 3 plan steps.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 10,
            "data_json": json!({
                "seq": 10,
                "kind": "task.updated",
                "data": {
                    "taskId": "task-plan-jitter",
                    "tasksVersion": 200,
                    "planSteps": [
                        { "id": "s1", "title": "步骤一", "status": "done" },
                        { "id": "s2", "title": "步骤二", "status": "in_progress" },
                        { "id": "s3", "title": "步骤三", "status": "pending" }
                    ],
                    "task": {
                        "taskId": "task-plan-jitter",
                        "projectId": "proj-plan",
                        "agentKey": "proj-plan:explicit",
                        "currentOwner": "proj-plan:explicit",
                        "sessionId": "main",
                        "title": "验证计划防抖动",
                        "status": "running",
                        "stage": "executing",
                        "ownerEpoch": 2,
                        "turnCount": 5,
                        "createdAt": "2026-12-30T01:00:00Z",
                        "updatedAt": "2026-12-30T01:10:00Z",
                        "planSteps": [
                            { "id": "s1", "title": "步骤一", "status": "done" },
                            { "id": "s2", "title": "步骤二", "status": "in_progress" },
                            { "id": "s3", "title": "步骤三", "status": "pending" }
                        ]
                    }
                }
            }).to_string()
        }
    }));

    // Stale HTTP runtime_status (tasksVersion = 199, only 2 steps).
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasksVersion": 199,
                "tasks": [{
                    "taskId": "task-plan-jitter",
                    "projectId": "proj-plan",
                    "agentKey": "proj-plan:explicit",
                    "currentOwner": "proj-plan:explicit",
                    "sessionId": "main",
                    "title": "验证计划防抖动",
                    "status": "running",
                    "stage": "executing",
                    "ownerEpoch": 2,
                    "turnCount": 5,
                    "createdAt": "2026-12-30T01:00:00Z",
                    "updatedAt": "2026-12-30T01:09:00Z",
                    "planSteps": [
                        { "id": "s1", "title": "步骤一", "status": "done" },
                        { "id": "s2", "title": "步骤二", "status": "in_progress" }
                    ]
                }]
            }).to_string()
        }
    }));

    // Stale SSE task.updated (nested data.tasksVersion = 198, only 2 planSteps).
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 11,
            "data_json": json!({
                "seq": 11,
                "kind": "task.updated",
                "data": {
                    "taskId": "task-plan-jitter",
                    "tasksVersion": 198,
                    "planSteps": [
                        { "id": "s1", "title": "步骤一", "status": "done" },
                        { "id": "s2", "title": "步骤二", "status": "in_progress" }
                    ],
                    "task": {
                        "taskId": "task-plan-jitter",
                        "projectId": "proj-plan",
                        "agentKey": "proj-plan:explicit",
                        "currentOwner": "proj-plan:explicit",
                        "sessionId": "main",
                        "title": "验证计划防抖动",
                        "status": "running",
                        "stage": "executing",
                        "ownerEpoch": 2,
                        "turnCount": 5,
                        "createdAt": "2026-12-30T01:00:00Z",
                        "updatedAt": "2026-12-30T01:08:00Z",
                        "planSteps": [
                            { "id": "s1", "title": "步骤一", "status": "done" },
                            { "id": "s2", "title": "步骤二", "status": "in_progress" }
                        ]
                    }
                }
            }).to_string()
        }
    }));

    let html = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        html.contains("1/3") && html.contains("步骤三"),
        "stale HTTP and SSE payloads must NOT drop the 3-step plan to 2 rows: {html}"
    );
}

#[test]
fn concurrent_task_capsule_renders_always_visible_telemetry_row_below() {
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
                    "id": "ws-tele",
                    "name": "telemetry",
                    "cwd": "/srv/telemetry",
                    "projects": [{
                        "id": "proj-tele",
                        "name": "telemetry",
                        "cwd": "/srv/telemetry",
                        "agents": [
                            { "key": "proj-tele:explicit", "role": "explicit", "name": "交互" },
                            { "key": "proj-tele:implicit", "role": "implicit", "name": "后台编排" }
                        ]
                    }]
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-tele" }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:proj-tele:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "messages": [
                    { "seq": 1, "kind": "chat.message", "data": { "role": "user", "content": "看遥测" } },
                    { "seq": 2, "kind": "chat.message", "data": { "role": "assistant", "content": "已派发后台任务。" } }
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
                    "taskId": "task-capsule-tele",
                    "projectId": "proj-tele",
                    "agentKey": "proj-tele:implicit",
                    "currentOwner": "proj-tele:implicit",
                    "sessionId": "main",
                    "title": "后台胶囊遥测任务",
                    "status": "running",
                    "stage": "executing",
                    "createdAt": "2026-12-30T06:00:00Z",
                    "updatedAt": "2026-12-30T08:00:00Z",
                    "lastExecutionAt": "2026-12-30T07:59:30Z",
                    "liveStats": {
                        "model": "omlx.DeepSeek-V4.1-Flash",
                        "lastRequestInputTokens": 100000,
                        "lastRequestOutputTokens": 2000,
                        "lastRequestCachedInputTokens": 95000,
                        "lastExecutionAt": "2026-12-30T07:59:30Z"
                    },
                    "planSteps": [
                        { "id": "s1", "title": "盘点入口", "status": "done" },
                        { "id": "s2", "title": "补遥测行", "status": "in_progress" }
                    ]
                }]
            }).to_string()
        }
    }));

    let tier1 = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        tier1.contains("v2-live-capsule-main"),
        "Tier 1 capsule must wrap main row in .v2-live-capsule-main: {tier1}"
    );
    assert!(
        tier1.contains("v2-live-capsule-pill") && tier1.contains("width:50%") && tier1.contains(">50%<"),
        "Tier 1 capsule must preserve progress pill & percentage: {tier1}"
    );
    assert!(
        tier1.contains("v2-live-capsule-telemetry"),
        "Tier 1 capsule must render always-visible .v2-live-capsule-telemetry row below: {tier1}"
    );
    assert!(
        tier1.contains(r#"data-live-activity-at="2026-12-30T07:59:30Z""#) && tier1.contains("距上次执行"),
        "telemetry row must include last execution time: {tier1}"
    );
    assert!(
        tier1.contains("缓存命中 95.0%") || tier1.contains("缓存命中 95%"),
        "telemetry row must include cache hit rate: {tier1}"
    );
    assert!(
        tier1.contains("单次请求 102.0K tok"),
        "telemetry row must include latest single request size: {tier1}"
    );
    assert!(
        tier1.contains("模型 omlx.DeepSeek-V4.1-Flash"),
        "telemetry row must include model name: {tier1}"
    );
    assert!(
        !tier1.contains("v2-live-capsule-telemetry") || !tier1.contains("v2-live-meta-detail"),
        "capsule telemetry items must never use hover/compact-hidden v2-live-meta-detail: {tier1}"
    );
}

#[test]
fn waiting_interactive_task_defaults_to_capsule_and_expands_on_click() {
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
                    "id": "ws-cap",
                    "name": "cap",
                    "cwd": "/srv/cap",
                    "projects": [{
                        "id": "proj-a",
                        "name": "cap",
                        "cwd": "/srv/cap",
                        "agents": [
                            { "key": "proj-a:explicit", "role": "explicit", "name": "交互" },
                            { "key": "proj-a:implicit", "role": "implicit", "name": "后台编排" }
                        ]
                    }]
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-a" }
    }));
    call_abi(json!({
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
                        "taskId": "t-exp-wait",
                        "title": "核查早报补交",
                        "directive": "d",
                        "projectId": "proj-a",
                        "agentKey": "proj-a:explicit",
                        "sessionId": "main",
                        "ownerEpoch": 1,
                        "status": "waiting",
                        "runtimeStatus": "idle",
                        "semanticStage": "等待后台编排",
                        "waitDetail": "等待后台编排：恢复采集",
                        "createdAt": "2026-12-30T07:00:00Z",
                        "updatedAt": "2026-12-30T08:10:00Z"
                    },
                    {
                        "taskId": "t-bg-wait",
                        "title": "恢复后台采集",
                        "directive": "d",
                        "projectId": "proj-a",
                        "agentKey": "proj-a:implicit",
                        "sessionId": "main",
                        "ownerEpoch": 1,
                        "status": "waiting",
                        "runtimeStatus": "idle",
                        "waitingOnTimer": true,
                        "semanticStage": "等待定时唤醒",
                        "waitDetail": "定时唤醒：晚报备稿",
                        "waitFireAt": "2026-12-30T11:52:00Z",
                        "createdAt": "2026-12-30T08:00:00Z",
                        "updatedAt": "2026-12-30T09:50:00Z"
                    }
                ]
            }).to_string()
        }
    }));

    let c3 = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        c3.contains(r#"data-live-tile-task="t-exp-wait""#),
        "waiting :explicit task must default to Tier 1 capsule: {c3}"
    );
    assert!(
        c3.contains(r#"data-live-tile-task="t-bg-wait""#),
        "waiting :implicit task must default to Tier 1 capsule: {c3}"
    );
    assert!(
        c3.contains("v2-live-tile v2-live-capsule-row is-wait") && c3.contains("v2-live-capsule-pill"),
        "waiting capsules must carry is-wait pill styling: {c3}"
    );
    assert!(
        c3.contains("后台待命（1）· 定时（1）") && !c3.contains("等待中（2）"),
        "section header must separate 后台待命（1）· 定时（1） above capsule-only views: {c3}"
    );
    assert!(
        c3.contains("等待后台编排：恢复采集") && c3.contains("晚报备稿") && c3.contains("约 12 分钟后触发"),
        "waiting capsules must show wait detail and timer countdown: {c3}"
    );
    assert!(
        !c3.contains(r#"class="v2-live-inline-card"#),
        "neither waiting task should render as expanded inline card by default: {c3}"
    );

    // Click waiting :explicit capsule -> expands to Tier 2 card with wait banner and collapse control.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:t-exp-wait" }
    }));
    let expanded = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        expanded.contains(r#"data-live-turn-task="t-exp-wait""#)
            && expanded.contains(r#"class="v2-live-wait-banner""#)
            && expanded.contains("收起 ▴"),
        "clicking waiting :explicit capsule must expand to Tier 2 card with wait banner and 收起 ▴: {expanded}"
    );
    assert!(
        expanded.contains(r#"data-live-tile-task="t-bg-wait""#),
        "sibling waiting capsule must stay collapsed: {expanded}"
    );

    // Actively running :explicit task still remains ForegroundExpanded.
    call_abi(json!({
        "cmd": "dispatch_action",
        "now_ms": 1798630801000i64,
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 101,
                "activeTasks": [
                    {
                        "taskId": "t-exp-run",
                        "title": "前台运行任务",
                        "directive": "d",
                        "projectId": "proj-a",
                        "agentKey": "proj-a:explicit",
                        "sessionId": "main",
                        "ownerEpoch": 2,
                        "status": "running",
                        "runtimeStatus": "busy",
                        "planSteps": [
                            { "id": "s1", "title": "步骤一", "status": "in_progress" }
                        ],
                        "createdAt": "2026-12-30T11:39:00Z",
                        "updatedAt": "2026-12-30T11:40:01Z"
                    },
                    {
                        "taskId": "t-bg-wait",
                        "title": "恢复后台采集",
                        "directive": "d",
                        "projectId": "proj-a",
                        "agentKey": "proj-a:implicit",
                        "sessionId": "main",
                        "ownerEpoch": 1,
                        "status": "waiting",
                        "runtimeStatus": "idle",
                        "waitingOnTimer": true,
                        "semanticStage": "等待定时唤醒",
                        "waitDetail": "定时唤醒：晚报备稿",
                        "waitFireAt": "2026-12-30T11:52:00Z",
                        "createdAt": "2026-12-30T08:00:00Z",
                        "updatedAt": "2026-12-30T09:50:00Z"
                    }
                ]
            }).to_string()
        }
    }));
    let running_html = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        running_html.contains(r#"data-live-turn-task="t-exp-run""#)
            && running_html.contains("v2-live-plan-list"),
        "actively running :explicit task must remain ForegroundExpanded: {running_html}"
    );
    assert!(
        running_html.contains(r#"data-live-tile-task="t-bg-wait""#),
        "background waiting task must stay a capsule alongside running foreground task: {running_html}"
    );
}

#[test]
fn transient_live_tile_folds_never_persist_hydrate_or_survive_session_switch() {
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
                    "id": "ws-cap",
                    "name": "cap",
                    "cwd": "/srv/cap",
                    "projects": [
                        {
                            "id": "proj-a",
                            "name": "cap-a",
                            "cwd": "/srv/cap",
                            "agents": [
                                { "key": "proj-a:explicit", "role": "explicit", "name": "交互" },
                                { "key": "proj-a:implicit", "role": "implicit", "name": "后台编排" }
                            ]
                        },
                        {
                            "id": "proj-b",
                            "name": "cap-b",
                            "cwd": "/srv/cap-b",
                            "agents": [
                                { "key": "proj-b:explicit", "role": "explicit", "name": "交互" }
                            ]
                        }
                    ]
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-a" }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "ui_state",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "state": {
                    "activeProjectId": "proj-a",
                    "activeAgentKey": "proj-a:explicit",
                    "expandedFolds": [
                        "live_tile:t-bg-wait",
                        "live_stream:t-bg-wait",
                        "live_turn_steps:t-bg-wait",
                        "live_thinking:t-bg-wait",
                        "completed_drawer"
                    ]
                }
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "tasksVersion": 1,
                "activeTasks": [{
                    "taskId": "t-bg-wait",
                    "title": "后台等待任务",
                    "directive": "d",
                    "projectId": "proj-a",
                    "agentKey": "proj-a:implicit",
                    "sessionId": "main",
                    "ownerEpoch": 1,
                    "status": "waiting",
                    "runtimeStatus": "idle",
                    "createdAt": "2026-12-30T08:00:00Z",
                    "updatedAt": "2026-12-30T09:50:00Z"
                }]
            }).to_string()
        }
    }));

    let hydrated = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        hydrated.contains(r#"data-live-tile-task="t-bg-wait""#)
            && !hydrated.contains(r#"data-live-turn-task="t-bg-wait""#),
        "stale hydrated live_tile/live_stream folds must be stripped so capsule stays collapsed: {hydrated}"
    );

    // Toggling transient live_tile fold must not emit save_ui_state containing live_tile:t-bg-wait.
    let toggle_resp = call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:t-bg-wait" }
    }));
    let toggle_effects = toggle_resp["payload"]["httpEffects"].to_string();
    assert!(
        !toggle_effects.contains("save_ui_state") && !toggle_effects.contains("live_tile:t-bg-wait"),
        "toggling transient live_tile fold must not trigger ui-state persistence: {toggle_effects}"
    );

    // While live_tile:t-bg-wait is open, a non-transient preference save must still exclude it.
    let pref_resp = call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "completed_drawer" }
    }));
    let pref_effects = pref_resp["payload"]["httpEffects"].to_string();
    assert!(
        pref_effects.contains("save_ui_state") && !pref_effects.contains("live_tile:t-bg-wait"),
        "save_ui_state must exclude transient live_tile folds: {pref_effects}"
    );

    // Switching projects closes live_tile:* so returning renders the task as a capsule again.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-b" }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-a" }
    }));
    let returned = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        returned.contains(r#"data-live-tile-task="t-bg-wait""#)
            && !returned.contains(r#"data-live-turn-task="t-bg-wait""#),
        "switching project and back must close transient live_tile folds: {returned}"
    );
}
