//! Whitebox test for human-visible Swarm Board Notes on the project Board panel.
//! Verifies:
//! 1. Opening Board queues `GET api/projects/<pid>/swarm-board?limit=60&includeRoster=true`.
//! 2. Hydrating swarm_board displays `.ha-board-card-note` on Worker cards and `.ha-board-notes-panel`.
//! 3. Toggling `board_notes_only` filters the feed to `kind == "note"` entries only.
//! 4. Receiving `swarm.board_message` SSE while on Board queues a refresh.

use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call_abi(payload: Value) -> Value {
    let raw = dispatch_ui_command_json(&payload.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

#[test]
fn board_panel_hydrates_worker_notes_filters_note_only_and_refreshes_on_sse() {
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
                    "id": "ws-bn",
                    "name": "notesproj",
                    "cwd": "/srv/notesproj",
                    "projects": [{
                        "id": "proj-bn",
                        "name": "notesproj",
                        "cwd": "/srv/notesproj",
                        "agents": [
                            { "key": "proj-bn:explicit", "role": "explicit", "name": "交互" },
                            { "key": "proj-bn:implicit", "role": "implicit", "name": "后台编排" }
                        ]
                    }]
                }]
            }).to_string()
        }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-bn" }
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
                    "taskId": "task-w1",
                    "projectId": "proj-bn",
                    "agentKey": "proj-bn:implicit",
                    "currentOwner": "proj-bn:implicit",
                    "subagentRole": "worker",
                    "title": "梳理持久化笔记索引",
                    "status": "running",
                    "stage": "executing",
                    "createdAt": "2026-12-30T02:00:00Z",
                    "updatedAt": "2026-12-30T02:10:00Z"
                }]
            }).to_string()
        }
    }));

    let open_res = call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "board" }
    }));
    let open_fx = serde_json::to_string(&open_res["payload"]["httpEffects"]).unwrap_or_default();
    assert!(
        open_fx.contains("api/projects/proj-bn/swarm-board"),
        "opening board must queue project swarm-board fetch: {open_fx}"
    );

    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "swarm_board:proj-bn",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "rootTaskId": "task-root",
                "headSeq": 2,
                "totalMessages": 2,
                "messages": [
                    {
                        "seq": 1,
                        "ts": "2026-12-30T02:05:00Z",
                        "fromTaskId": "task-w1",
                        "fromName": "梳理持久化笔记索引",
                        "fromRole": "worker",
                        "kind": "progress",
                        "text": "常规进展：已完成接口摸底"
                    },
                    {
                        "seq": 2,
                        "ts": "2026-12-30T02:09:00Z",
                        "fromTaskId": "task-w1",
                        "fromName": "梳理持久化笔记索引",
                        "fromRole": "worker",
                        "kind": "note",
                        "text": "踩坑记录：嵌套 data.tasksVersion 必须优先读取"
                    }
                ],
                "latestNotesByTask": {
                    "task-w1": {
                        "seq": 2,
                        "ts": "2026-12-30T02:09:00Z",
                        "kind": "note",
                        "text": "踩坑记录：嵌套 data.tasksVersion 必须优先读取",
                        "fromName": "梳理持久化笔记索引",
                        "fromRole": "worker"
                    }
                },
                "roster": []
            }).to_string()
        }
    }));

    let layer1_html = call_abi(json!({ "cmd": "render_surface", "surface": "c6" }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        layer1_html.contains("ha-board-card-note")
            && layer1_html.contains("踩坑记录：嵌套 data.tasksVersion 必须优先读取"),
        "Layer 1 root row must display latest note: {layer1_html}"
    );

    // Drill into Layer 2 task control view (Comm Board -> Shared DAG -> standalone member cards).
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "board_ui_control", "op": "open_root", "value": "task-w1" }
    }));
    let board_html = call_abi(json!({ "cmd": "render_surface", "surface": "c6" }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        board_html.contains(r#"data-board-notes="panel""#)
            && board_html.contains("常规进展：已完成接口摸底")
            && board_html.contains(r#"data-ha-dag="1""#)
            && board_html.contains("ha-member-card")
            && board_html.contains("ha-telemetry-strip")
            && board_html.contains("ha-card-notes"),
        "Layer 2 must render top Team Comm Board, shared DAG, and standalone member cards with telemetry & notes: {board_html}"
    );

    // Filter embedded member card notes to note-only entries.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "board_notes_only" }
    }));
    let filtered_html = call_abi(json!({ "cmd": "render_surface", "surface": "c6" }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        filtered_html.contains("踩坑记录：嵌套 data.tasksVersion 必须优先读取"),
        "note-only filter must keep kind=note inside member card: {filtered_html}"
    );
    let card_slice = filtered_html.split("ha-member-card").nth(1).unwrap_or("");
    assert!(
        !card_slice.contains("常规进展：已完成接口摸底"),
        "note-only filter must hide kind=progress inside member card: {card_slice}"
    );

    // SSE swarm.board_message triggers refresh while Board is active.
    let sse_res = call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 99,
            "data_json": json!({
                "seq": 99,
                "kind": "swarm.board_message",
                "data": { "projectId": "proj-bn", "rootTaskId": "task-root" }
            }).to_string()
        }
    }));
    let sse_fx = serde_json::to_string(&sse_res["payload"]["httpEffects"]).unwrap_or_default();
    assert!(
        sse_fx.contains("api/projects/proj-bn/swarm-board"),
        "swarm.board_message SSE on Board must queue swarm-board refresh: {sse_fx}"
    );
}

#[test]
fn global_ceo_board_fetches_scoped_global_swarm_board() {
    assert_eq!(
        call_abi(json!({
            "cmd": "boot",
            "viewport_width_px": 1440,
            "form_factor": "desktop",
            "live_sync": true
        }))["ok"],
        true
    );
    let open_res = call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "board" }
    }));
    let open_fx = serde_json::to_string(&open_res["payload"]["httpEffects"]).unwrap_or_default();
    assert!(
        open_fx.contains("api/projects/global/swarm-board?scope=global&limit=60&includeRoster=true"),
        "opening global CEO board must fetch scope=global swarm-board: {open_fx}"
    );
}
