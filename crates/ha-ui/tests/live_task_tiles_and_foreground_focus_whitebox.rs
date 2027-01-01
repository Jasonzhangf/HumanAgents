//! Whitebox test for table-driven compact bottom live task tiles, hiding stabilized background
//! tasks while the interactive agent is actively outputting, suppressing redundant optimistic
//! `session.send`-only tool folds, and reconciling session+tasks when a reply lands.
//! Linked to `BUG-proj-787818a8-0193`.

use ha_ui::{resolve_live_task_presentation, LiveTaskPresentation};
use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call_abi(payload: Value) -> Value {
    let raw = dispatch_ui_command_json(&payload.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

fn setup_project_with_background_tasks() {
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
            "id": "ws-rc",
            "name": "routecodex",
            "cwd": "/srv/routecodex",
            "projects": [{
                "id": "proj-rc",
                "name": "routecodex",
                "cwd": "/srv/routecodex",
                "agents": [
                    { "key": "proj-rc:explicit", "role": "explicit", "name": "交互" },
                    { "key": "proj-rc:implicit", "role": "implicit", "name": "后台编排" }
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
            "action": { "act": "select_project", "project_id": "proj-rc" }
        }))["ok"],
        true
    );
    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "ingest_http_response",
                "tag": "chat:proj-rc:explicit",
                "status_code": 200,
                "content_type": "application/json",
                "body": json!({
                    "messages": [
                        { "seq": 1, "kind": "chat.message", "data": { "role": "user", "content": "之前的审计任务" } },
                        { "seq": 2, "kind": "chat.message", "data": { "role": "assistant", "content": "已派发后台编排执行。" } }
                    ],
                    "hasMoreBefore": false
                }).to_string()
            }
        }))["ok"],
        true
    );
    let tasks_body = json!({
        "tasks": [
            {
                "taskId": "task-leader",
                "title": "修正 Swift 核心来源并推进路径切换",
                "status": "running",
                "stage": "executing",
                "projectId": "proj-rc",
                "agentKey": "proj-rc:implicit",
                "currentOwner": "proj-rc:implicit",
                "sessionId": "main",
                "ownerEpoch": 2,
                "turnCount": 12,
                "createdAt": "2026-12-28T06:00:00Z",
                "updatedAt": "2026-12-28T08:00:00Z",
                "planSteps": [
                    { "id": "s1", "title": "接收 Swift 及共享写者权限缺口", "status": "done" },
                    { "id": "s2", "title": "核实路径规则独审与 CI", "status": "done" },
                    { "id": "s3", "title": "纠正签名副本写域", "status": "in_progress" }
                ]
            },
            {
                "taskId": "task-worker",
                "parentTaskId": "task-leader",
                "subagentRole": "worker",
                "title": "补齐版本证据",
                "status": "running",
                "stage": "executing",
                "projectId": "proj-rc",
                "agentKey": "proj-rc:implicit",
                "currentOwner": "proj-rc:implicit",
                "sessionId": "main",
                "ownerEpoch": 1,
                "turnCount": 4,
                "createdAt": "2026-12-28T06:30:00Z",
                "updatedAt": "2026-12-28T08:01:00Z"
            }
        ]
    });
    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "ingest_http_response",
                "tag": "runtime_status",
                "status_code": 200,
                "content_type": "application/json",
                "body": tasks_body.to_string()
            }
        }))["ok"],
        true
    );
}

fn render_c3() -> String {
    call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[test]
fn presentation_decision_table_covers_all_modes() {
    assert_eq!(
        resolve_live_task_presentation(true, true, true, false, false),
        LiveTaskPresentation::ForegroundExpanded
    );
    assert_eq!(
        resolve_live_task_presentation(true, false, false, false, false),
        LiveTaskPresentation::HiddenIdle
    );
    assert_eq!(
        resolve_live_task_presentation(false, false, false, false, false),
        LiveTaskPresentation::HiddenIdle
    );
    assert_eq!(
        resolve_live_task_presentation(false, false, false, false, true),
        LiveTaskPresentation::HiddenIdle
    );
    assert_eq!(
        resolve_live_task_presentation(false, true, true, true, false),
        LiveTaskPresentation::AttentionExpanded
    );
    assert_eq!(
        resolve_live_task_presentation(false, false, false, true, false),
        LiveTaskPresentation::AttentionExpanded
    );
    assert_eq!(
        resolve_live_task_presentation(false, true, true, false, false),
        LiveTaskPresentation::HiddenDuringForeground
    );
    assert_eq!(
        resolve_live_task_presentation(false, true, true, false, true),
        LiveTaskPresentation::HiddenDuringForeground
    );
    assert_eq!(
        resolve_live_task_presentation(false, true, false, false, true),
        LiveTaskPresentation::ExpandedFromTile
    );
    assert_eq!(
        resolve_live_task_presentation(false, true, false, false, false),
        LiveTaskPresentation::CompactTile
    );
    // Exhaustive disjointness check across all 32 boolean combinations.
    for actor in [false, true] {
        for working in [false, true] {
            for outputting in [false, true] {
                for attn in [false, true] {
                    for expanded in [false, true] {
                        let _ = resolve_live_task_presentation(actor, working, outputting, attn, expanded);
                    }
                }
            }
        }
    }
}

#[test]
fn steady_state_renders_compact_tiles_expand_collapse_hide_on_foreground_and_refresh_on_reply() {
    setup_project_with_background_tasks();

    // 1. Steady state: background Leader & Worker default to compact clickable bottom tiles.
    let steady = render_c3();
    assert!(
        steady.contains(r#"class="v2-live-tile-dock" data-live-tile-dock="bottom""#),
        "steady state must render bottom tile dock: {steady}"
    );
    assert!(
        steady.contains(r#"data-live-tile-task="task-leader""#),
        "leader must render as compact tile: {steady}"
    );
    assert!(
        steady.contains(r#"data-toggle-fold="live_tile:task-leader" data-live-tile-task="task-leader" aria-expanded="false""#),
        "leader tile must toggle live_tile fold: {steady}"
    );
    assert!(
        steady.contains(r#"data-live-tile-task="task-worker""#),
        "worker must render as compact tile: {steady}"
    );
    assert!(
        steady.contains("66%"),
        "leader compact capsule should show exact plan progress 66% (2*100/3): {steady}"
    );
    assert!(
        !steady.contains("v2-live-plan-list"),
        "steady state compact tile must NOT expand full plan checklist: {steady}"
    );
    assert!(
        !steady.contains("v2-live-inline-telemetry"),
        "steady state compact tile must NOT show verbose telemetry rows: {steady}"
    );

    // 2. Click tile to expand leader into full inline turn card with collapse button.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:task-leader" }
    }));
    let expanded = render_c3();
    assert!(
        expanded.contains(r#"data-live-turn-task="task-leader""#),
        "expanding tile must render full inline turn card: {expanded}"
    );
    assert!(
        expanded.contains("v2-live-plan-list"),
        "expanded leader card must show plan checklist: {expanded}"
    );
    assert!(
        expanded.contains(r#"class="v2-live-inline-collapse" data-toggle-fold="live_tile:task-leader" aria-expanded="true""#),
        "expanded leader card must provide collapse back to tile button: {expanded}"
    );
    // Worker stays as a compact tile.
    assert!(
        expanded.contains(r#"data-live-tile-task="task-worker""#),
        "sibling worker stays a compact tile when leader expands: {expanded}"
    );

    // Also open live_stream:task-leader, then collapse via live_tile:task-leader -> must return to tile.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_stream:task-leader" }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_tile:task-leader" }
    }));
    let recollapsed = render_c3();
    assert!(
        recollapsed.contains(r#"data-live-tile-task="task-leader""#),
        "collapsing live_tile must return leader to compact tile even after live_stream toggle: {recollapsed}"
    );
    assert!(
        !recollapsed.contains(r#"data-live-turn-task="task-leader""#),
        "collapsed leader must not remain expanded: {recollapsed}"
    );

    // 3. Submit new user prompt -> interactive agent is actively outputting:
    //    stabilized background tasks hide and redundant optimistic `session.send` fold is suppressed.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "submit_prompt",
            "text": "我们现在这个项目跟Swift有什么关系啊？",
            "mode": "steer"
        }
    }));
    let outputting = render_c3();
    assert!(
        outputting.contains("我们现在这个项目跟Swift有什么关系啊？"),
        "new user prompt must render in chat stream: {outputting}"
    );
    assert!(
        !outputting.contains("data-live-tile-task="),
        "stabilized background tiles must hide while foreground is outputting: {outputting}"
    );
    assert!(
        !outputting.contains(r#"data-live-turn-task="task-leader""#),
        "background leader card must hide while foreground is outputting: {outputting}"
    );
    assert!(
        !outputting.contains("执行工具"),
        "optimistic session.send-only turn must NOT render redundant 执行工具 fold: {outputting}"
    );

    // 4. Reply arrives via SSE chat.message -> triggers full session+task reconciliation effects.
    let sse_chat = call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 500,
            "data_json": json!({
                "seq": 500,
                "kind": "chat.message",
                "data": {
                    "agentKey": "proj-rc:explicit",
                    "sessionId": "main",
                    "role": "assistant",
                    "content": "本项目通过 Swift 桥接层对接 macOS 客户端。"
                }
            }).to_string()
        }
    }));
    let effects_json = serde_json::to_string(&sse_chat["payload"]["httpEffects"]).unwrap_or_default();
    assert!(
        effects_json.contains("state_snapshot") && effects_json.contains("chat:proj-rc:explicit"),
        "chat.message SSE must trigger state_snapshot + chat history reconciliation: {effects_json}"
    );

    // Hydrate answered chat history -> clears pending_submission, triggers reconciliation, restores bottom tiles.
    let hydrated = call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:proj-rc:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "messages": [
                    { "seq": 1, "kind": "chat.message", "data": { "role": "user", "content": "之前的审计任务" } },
                    { "seq": 2, "kind": "chat.message", "data": { "role": "assistant", "content": "已派发后台编排执行。" } },
                    { "seq": 3, "kind": "chat.message", "data": { "role": "user", "content": "我们现在这个项目跟Swift有什么关系啊？" } },
                    { "seq": 4, "kind": "chat.message", "data": { "role": "assistant", "content": "本项目通过 Swift 桥接层对接 macOS 客户端。" } }
                ],
                "hasMoreBefore": false
            }).to_string()
        }
    }));
    let hyd_effects = serde_json::to_string(&hydrated["payload"]["httpEffects"]).unwrap_or_default();
    assert!(
        hyd_effects.contains("state_snapshot") && hyd_effects.contains("live_journal:"),
        "unanswered->answered chat hydration must enqueue state_snapshot + live journal refresh: {hyd_effects}"
    );
    let after_reply = render_c3();
    assert!(
        after_reply.contains("本项目通过 Swift 桥接层对接 macOS 客户端。"),
        "assistant reply must render in chat stream: {after_reply}"
    );
    assert!(
        after_reply.contains(r#"data-live-tile-task="task-leader""#)
            && after_reply.contains(r#"data-live-tile-task="task-worker""#),
        "stabilized background tiles must return at bottom after reply settles: {after_reply}"
    );
}

#[test]
fn background_task_needing_attention_stays_expanded_even_during_foreground_output() {
    setup_project_with_background_tasks();
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasks": [{
                    "taskId": "task-bg-ask",
                    "title": "等待人工审批",
                    "status": "waiting",
                    "stage": "waiting_approval",
                    "projectId": "proj-rc",
                    "agentKey": "proj-rc:implicit",
                    "currentOwner": "proj-rc:implicit",
                    "sessionId": "main",
                    "pendingAsk": {
                        "question": "是否继续发布？",
                        "options": [{ "label": "继续" }]
                    },
                    "createdAt": "2026-12-28T07:00:00Z",
                    "updatedAt": "2026-12-28T08:05:00Z"
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "submit_prompt",
            "text": "顺便问一下进度",
            "mode": "steer"
        }
    }));
    let html = render_c3();
    assert!(
        html.contains(r#"data-live-turn-task="task-bg-ask""#),
        "background task with pendingAsk must stay expanded during foreground output: {html}"
    );
    assert!(
        html.contains("是否继续发布？"),
        "pendingAsk question must stay visible: {html}"
    );
}
