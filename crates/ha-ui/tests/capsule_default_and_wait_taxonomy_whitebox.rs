//! Whitebox regression tests for BUG-proj-787818a8-0234:
//! 1. Under interactive (`:explicit`) agent view, all background-executing / internally coordinated /
//!    handed-off / standby / non-user-dispatched tasks MUST default to compact capsules (`CompactTile`)
//!    and expand only on click (`live_tile:<tid>`) or when genuine human decision is required.
//! 2. Sidebar, session rows, and stream dock cleanly separate Human Todo (`待审批` / `待确认`),
//!    Background Standby (`后台待命 N`), and Scheduled Timers (`定时 N`), eliminating yellow `等待 N`
//!    conflation on background standby and scheduled projects like 每日科技早晚报.

use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call_abi(payload: Value) -> Value {
    let raw = dispatch_ui_command_json(&payload.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

fn render_surface(surface: &str) -> String {
    let res = call_abi(json!({ "cmd": "render_surface", "surface": surface }));
    assert_eq!(res["ok"], true, "render_surface({surface}) failed: {res}");
    res["payload"]["html"].as_str().unwrap_or("").to_string()
}

#[test]
fn background_and_non_foreground_tasks_under_interactive_agent_default_to_capsules() {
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
                    "id": "ws-news",
                    "name": "everyday-news",
                    "cwd": "/srv/everyday-news",
                    "projects": [{
                        "id": "proj-news",
                        "name": "每日科技早晚报",
                        "cwd": "/srv/everyday-news",
                        "agents": [
                            { "key": "proj-news:explicit", "role": "explicit", "name": "交互" },
                            { "key": "proj-news:implicit", "role": "implicit", "name": "后台编排" }
                        ]
                    }]
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-news" }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:proj-news:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "messages": [
                    { "seq": 1, "kind": "chat.message", "data": { "role": "user", "content": "核查早晚报" } },
                    { "seq": 2, "kind": "chat.message", "data": { "role": "assistant", "content": "已安排后台编排跟进。" } }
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
                        "taskId": "t-imp-blocked",
                        "projectId": "proj-news",
                        "agentKey": "proj-news:implicit",
                        "currentOwner": "proj-news:implicit",
                        "sessionId": "main",
                        "title": "恢复 Ego 后台采集并协调子任务",
                        "status": "blocked",
                        "stage": "blocked_escalated",
                        "error": "Yield to parallel worker",
                        "pendingApproval": {
                            "approvalId": "ap-internal-1",
                            "kind": "feedback",
                            "reason": "Internal worker coordination",
                            "requestedBy": "proj-news:worker",
                            "originInitiator": "proj-news:implicit",
                            "currentApprover": "proj-news:implicit",
                            "escalationChain": ["proj-news:implicit"],
                            "requiresHuman": false,
                            "createdAt": "2026-12-30T08:00:00Z"
                        },
                        "createdAt": "2026-12-30T08:00:00Z",
                        "updatedAt": "2026-12-30T08:05:00Z"
                    },
                    {
                        "taskId": "t-worker-transient",
                        "parentTaskId": "t-imp-blocked",
                        "subagentRole": "worker",
                        "projectId": "proj-news",
                        "agentKey": "proj-news:implicit",
                        "currentOwner": "proj-news:implicit",
                        "sessionId": "main",
                        "title": "抓取科技新闻源并重试",
                        "status": "running",
                        "stage": "executing",
                        "createdAt": "2026-12-30T08:01:00Z",
                        "updatedAt": "2026-12-30T08:06:00Z"
                    },
                    {
                        "taskId": "t-exp-handed-off",
                        "projectId": "proj-news",
                        "agentKey": "proj-news:explicit",
                        "currentOwner": "proj-news:implicit",
                        "creatorId": "user",
                        "sessionId": "main",
                        "title": "已转交后台编排的晚报预演",
                        "status": "running",
                        "stage": "executing",
                        "deliveryOutcome": "handed_off",
                        "createdAt": "2026-12-30T08:02:00Z",
                        "updatedAt": "2026-12-30T08:07:00Z"
                    },
                    {
                        "taskId": "t-exp-standby",
                        "projectId": "proj-news",
                        "agentKey": "proj-news:explicit",
                        "currentOwner": "proj-news:explicit",
                        "creatorId": "user",
                        "sessionId": "main",
                        "title": "核查 08:00 早报未出报并待命跟进",
                        "status": "waiting",
                        "runtimeStatus": "idle",
                        "deliveryOutcome": "executed_pending_review",
                        "createdAt": "2026-12-30T07:00:00Z",
                        "updatedAt": "2026-12-30T08:08:00Z"
                    },
                    {
                        "taskId": "t-exp-ceo-ticket",
                        "projectId": "proj-news",
                        "agentKey": "proj-news:explicit",
                        "currentOwner": "proj-news:explicit",
                        "creatorId": "global:ceo",
                        "sessionId": "main",
                        "title": "Ticket [tkt-ceo-0058] 后台工单异步验收",
                        "status": "running",
                        "stage": "executing",
                        "createdAt": "2026-12-30T08:03:00Z",
                        "updatedAt": "2026-12-30T08:09:00Z"
                    }
                ]
            }).to_string()
        }
    }));

    // Inject transient_error step on t-worker-transient detail to ensure historical retry never breaks capsule default.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:t-worker-transient",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "task": {
                    "taskId": "t-worker-transient",
                    "parentTaskId": "t-imp-blocked",
                    "subagentRole": "worker",
                    "projectId": "proj-news",
                    "agentKey": "proj-news:implicit",
                    "currentOwner": "proj-news:implicit",
                    "sessionId": "main",
                    "title": "抓取科技新闻源并重试",
                    "status": "running",
                    "stage": "executing",
                    "createdAt": "2026-12-30T08:01:00Z",
                    "updatedAt": "2026-12-30T08:06:00Z"
                },
                "journal": [
                    {
                        "seq": 1,
                        "kind": "task.retry",
                        "ts": "2026-12-30T08:04:00Z",
                        "data": { "reason": "provider timeout" }
                    }
                ]
            }).to_string()
        }
    }));

    let c3 = render_surface("c3");
    assert!(
        c3.contains(r#"data-live-tile-dock="bottom""#),
        "capsule dock must render under interactive agent: {c3}"
    );
    for tid in [
        "t-imp-blocked",
        "t-worker-transient",
        "t-exp-handed-off",
        "t-exp-standby",
        "t-exp-ceo-ticket",
    ] {
        assert!(
            c3.contains(&format!(r#"data-live-tile-task="{tid}""#)),
            "background/standby task {tid} MUST default to compact capsule pill: {c3}"
        );
        assert!(
            !c3.contains(&format!(r#"data-live-turn-task="{tid}""#)),
            "background/standby task {tid} MUST NOT auto-expand into inline card: {c3}"
        );
    }

    // Clicking a capsule must still expand it to Tier 2 inline card.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:t-imp-blocked" }
    }));
    let c3_expanded = render_surface("c3");
    assert!(
        c3_expanded.contains(r#"data-live-turn-task="t-imp-blocked""#),
        "clicking capsule must expand it on demand: {c3_expanded}"
    );
}

#[test]
fn sidebar_and_session_separate_human_todo_background_standby_and_scheduled_timers() {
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
                "workspaces": [
                    {
                        "id": "ws-news",
                        "name": "everyday-news",
                        "cwd": "/srv/everyday-news",
                        "projects": [{
                            "id": "proj-news",
                            "name": "每日科技早晚报",
                            "cwd": "/srv/everyday-news",
                            "agents": [
                                { "key": "proj-news:explicit", "role": "explicit", "name": "交互" },
                                { "key": "proj-news:implicit", "role": "implicit", "name": "后台编排" }
                            ]
                        }]
                    },
                    {
                        "id": "ws-human",
                        "name": "human-proj",
                        "cwd": "/srv/human-proj",
                        "projects": [{
                            "id": "proj-human",
                            "name": "人工审批项目",
                            "cwd": "/srv/human-proj",
                            "agents": [
                                { "key": "proj-human:explicit", "role": "explicit", "name": "交互" }
                            ]
                        }]
                    }
                ]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "agent_sessions:proj-news:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "agentKey": "proj-news:explicit",
                "sessions": [{
                    "sessionId": "main",
                    "title": "每日早晚报主会话",
                    "isMain": true,
                    "hasLiveTask": false,
                    "acceptsExternalIngress": true,
                    "lastMessagePreview": "已配置早晚定时",
                    "updatedAt": "2026-12-30T08:00:00Z",
                    "archived": false
                }]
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
                "pendingTimers": [
                    { "timerId": "tmr-0800", "projectId": "proj-news", "agentKey": "proj-news:explicit" },
                    { "timerId": "tmr-2000", "projectId": "proj-news", "agentKey": "proj-news:explicit" }
                ],
                "tasks": [
                    {
                        "taskId": "t-timer-wait",
                        "projectId": "proj-news",
                        "agentKey": "proj-news:implicit",
                        "sessionId": "main",
                        "title": "等待 20:00 晚报定时唤醒",
                        "status": "waiting",
                        "runtimeStatus": "idle",
                        "waitingOnTimer": true,
                        "semanticStage": "等待定时唤醒",
                        "createdAt": "2026-12-30T08:00:00Z",
                        "updatedAt": "2026-12-30T08:10:00Z"
                    },
                    {
                        "taskId": "t-bg-standby",
                        "projectId": "proj-news",
                        "agentKey": "proj-news:implicit",
                        "sessionId": "main",
                        "title": "等待后台采集脚本回传",
                        "status": "waiting",
                        "runtimeStatus": "idle",
                        "semanticStage": "等待后台命令完成",
                        "createdAt": "2026-12-30T08:00:00Z",
                        "updatedAt": "2026-12-30T08:11:00Z"
                    },
                    {
                        "taskId": "t-human-ap",
                        "projectId": "proj-human",
                        "agentKey": "proj-human:explicit",
                        "sessionId": "main",
                        "title": "需人类确认发布",
                        "status": "waiting",
                        "runtimeStatus": "idle",
                        "pendingApproval": {
                            "approvalId": "ap-human-1",
                            "kind": "permission",
                            "reason": "确认对外发送",
                            "requiresHuman": true,
                            "currentApprover": "human"
                        },
                        "createdAt": "2026-12-30T08:00:00Z",
                        "updatedAt": "2026-12-30T08:12:00Z"
                    }
                ]
            }).to_string()
        }
    }));

    let c2 = render_surface("c2");
    let news_blk = c2
        .split(r#"<div class="proj-node "#)
        .find(|b| b.contains(r#"data-select-project="proj-news""#))
        .expect("proj-news in sidebar");
    assert!(
        news_blk.contains("定时 2"),
        "proj-news must explicitly render 定时 2 badge in sidebar: {news_blk}"
    );
    assert!(
        news_blk.contains("后台待命 1"),
        "proj-news must show 后台待命 1 (excluding timer-waiting task) instead of conflated 等待 N: {news_blk}"
    );
    assert!(
        !news_blk.contains("等待 ") && !news_blk.contains("待审批"),
        "proj-news must NOT show yellow 等待 N or 待审批: {news_blk}"
    );

    let human_blk = c2
        .split(r#"<div class="proj-node "#)
        .find(|b| b.contains(r#"data-select-project="proj-human""#))
        .expect("proj-human in sidebar");
    assert!(
        human_blk.contains(r#"title="待审批 1""#),
        "proj-human must show human approval badge 待审批 1: {human_blk}"
    );
    assert!(
        !human_blk.contains("后台待命"),
        "human-only approval must NOT be counted as 后台待命: {human_blk}"
    );
}
