use ha_ui::dispatch_ui_command_json;
use ha_ui::wire_tables::{normalize_board_subview, resolve_ui_presentation_policy};
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

fn render_surface(surface: &str) -> String {
    dispatch(json!({ "cmd": "render_surface", "surface": surface }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

fn boot_project_fixture() {
    let boot = dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}));
    assert_eq!(boot["ok"], true);
    let ws = json!({
        "globalProjects": [{"id": "global", "name": "全局总控", "agents": [{"key": "global:ceo", "role": "ceo", "name": "CEO"}]}],
        "workspaces": [{
            "id": "ws-nd",
            "name": "HumanAgent",
            "cwd": "/srv/humanagent",
            "projects": [{
                "id": "proj-nd",
                "name": "HumanAgent",
                "cwd": "/srv/humanagent",
                "agents": [
                    {"key": "proj-nd:explicit", "role": "explicit", "name": "交互"},
                    {"key": "proj-nd:implicit", "role": "implicit", "name": "后台编排"}
                ]
            }]
        }]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": ws.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-nd" }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasks": [
                    {
                        "taskId": "task-fg-1",
                        "projectId": "proj-nd",
                        "agentKey": "proj-nd:explicit",
                        "title": "Foreground task",
                        "status": "running",
                        "createdAt": "2026-12-31T19:00:00Z",
                        "updatedAt": "2026-12-31T19:01:00Z",
                        "liveStats": {
                            "providerId": "agy",
                            "model": "claude-sonnet-4",
                            "totalTokens": 1200,
                            "lastActivityAt": "2026-12-31T19:01:00Z"
                        }
                    },
                    {
                        "taskId": "task-bg-1",
                        "projectId": "proj-nd",
                        "agentKey": "proj-nd:implicit",
                        "subagentRole": "worker",
                        "title": "Background worker",
                        "status": "running",
                        "createdAt": "2026-12-31T19:00:00Z",
                        "updatedAt": "2026-12-31T19:01:00Z"
                    }
                ]
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:task-fg-1",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "task": {
                    "taskId": "task-fg-1",
                    "projectId": "proj-nd",
                    "agentKey": "proj-nd:explicit",
                    "title": "Foreground task",
                    "status": "running",
                    "createdAt": "2026-12-31T19:00:00Z",
                    "updatedAt": "2026-12-31T19:01:00Z"
                },
                "journal": [
                    { "seq": 1, "ts": "2026-12-31T19:00:10Z", "kind": "model.reasoning", "data": { "text": "内部推理步骤" } },
                    { "seq": 2, "ts": "2026-12-31T19:00:20Z", "kind": "tool.call", "data": { "name": "exec_command", "arguments": { "cmd": "cargo test" } } },
                    { "seq": 3, "ts": "2026-12-31T19:00:30Z", "kind": "tool.result", "data": { "ok": true, "output": "test result: ok" } }
                ]
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:proj-nd:explicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "messages": [
                    { "seq": 1, "kind": "chat.message", "ts": "2026-12-31T18:55:00Z", "data": { "role": "user", "content": "[来自 worker-1] 已完成构建产物校验" } },
                    { "seq": 2, "kind": "chat.message", "ts": "2026-12-31T18:56:00Z", "data": { "role": "assistant", "content": "已收到 worker 汇报。", "toolTraces": [{ "toolName": "read_file", "summary": "查看日志" }] } },
                    { "seq": 3, "kind": "chat.message", "ts": "2026-12-31T18:57:00Z", "data": { "role": "assistant", "content": "旧任务已完成。", "isTaskConclusion": true, "taskTitle": "旧任务", "outcome": "succeeded", "summary": "全部通过" } }
                ]
            }).to_string()
        }
    }));
}

#[test]
fn policy_table_and_board_subview_normalizer_are_exhaustive() {
    let normal = resolve_ui_presentation_policy(false);
    assert!(!normal.show_debug_strip);
    assert!(!normal.show_scope_debug_entries);
    assert!(!normal.show_inline_telemetry);
    assert!(!normal.show_inline_thinking);
    assert!(!normal.show_inline_tree_chrome);
    assert!(!normal.show_inline_trace_link);
    assert!(!normal.show_step_speed_telemetry);
    assert!(normal.collapse_background_tasks_bar);
    assert!(!normal.show_historical_tool_traces);
    assert!(!normal.show_full_conclusion_chrome);
    assert!(!normal.show_board_member_telemetry);

    let debug = resolve_ui_presentation_policy(true);
    assert!(debug.show_debug_strip);
    assert!(debug.show_scope_debug_entries);
    assert!(debug.show_inline_telemetry);
    assert!(debug.show_inline_thinking);
    assert!(debug.show_inline_tree_chrome);
    assert!(debug.show_inline_trace_link);
    assert!(debug.show_step_speed_telemetry);
    assert!(!debug.collapse_background_tasks_bar);
    assert!(debug.show_historical_tool_traces);
    assert!(debug.show_full_conclusion_chrome);
    assert!(debug.show_board_member_telemetry);

    assert_eq!(normalize_board_subview("dag"), "dag");
    assert_eq!(normalize_board_subview("list"), "list");
    assert_eq!(normalize_board_subview("unknown"), "list");
}

#[test]
fn normal_vs_debug_presentation_gates_shell_stream_history_and_board() {
    boot_project_fixture();

    // 1. Topbar debug toggle & Scope Menu split (Normal)
    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "toggle_scope_menu" } }));
    let c1_normal = render_surface("c1");
    let scope_normal = c1_normal
        .split(r#"id="ha-scope-menu""#)
        .nth(1)
        .and_then(|s| s.split("</header>").next())
        .expect("scope menu inside c1");
    assert!(c1_normal.contains(r#"id="btn-debug-toggle""#), "topbar must expose debug toggle");
    assert!(!c1_normal.contains("ha-debug-strip"), "debug strip hidden in normal mode");
    assert!(scope_normal.contains(r#"data-open-drawer="approvals""#));
    assert!(scope_normal.contains(r#"data-goto-panel="stats""#));
    assert!(!scope_normal.contains("pop-title-debug"), "debug section hidden in scope menu during normal mode");
    assert!(!scope_normal.contains(r#"data-open-drawer="context""#), "context drawer hidden in normal scope menu: {scope_normal}");

    // 2. Session live card Level 0 + background counter bar + clean history (Normal)
    let c3_normal = render_surface("c3");
    assert!(!c3_normal.contains(r#"class="v2-mode-switch""#), "no duplicate mode switcher in session tabs");
    assert!(c3_normal.contains(r#"data-live-liveness="1""#), "liveness badge visible in normal mode");
    assert!(!c3_normal.contains("v2-live-inline-telemetry"), "inline telemetry hidden in normal mode");
    assert!(!c3_normal.contains("v2-live-inline-drill"), "inline trace link hidden in normal mode");
    assert!(c3_normal.contains(r#"class="v2-bg-tasks-bar""#), "background tasks collapsed to single bar in normal mode");
    assert!(c3_normal.contains("1 个后台执行中"), "background counter bar shows live count");
    assert!(c3_normal.contains("已完成构建产物校验"), "incoming forwarded message preserved in normal mode");
    assert!(!c3_normal.contains("tool-trace-box"), "historical tool trace fold hidden in normal mode");
    assert!(c3_normal.contains("v2-conclusion-chip"), "compact conclusion chip rendered in normal mode");
    assert!(!c3_normal.contains("task-conclusion-banner"), "heavy conclusion banner hidden in normal mode");

    // 3. Level 1 & Level 2 progressive expand on foreground progress card (Normal)
    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "toggle_fold", "fold_key": "live_stream:task-fg-1" } }));
    let c3_l1 = render_surface("c3");
    assert!(c3_l1.contains("v2-live-step-item"), "Level 1 shows expandable tool execution rows");
    assert!(c3_l1.contains("v2-live-step-detail"), "Level 2 contains tool detail inside <details>");
    assert!(!c3_l1.contains("v2-live-step-speed"), "step tok/s hidden in normal mode");
    assert!(!c3_l1.contains("v2-live-step-ts"), "verbose step timestamp hidden in normal mode");
    assert!(!c3_l1.contains("v2-live-thinking"), "thinking stream hidden in normal mode");

    // 4. Board secondary subview: list (default) vs dag (Normal)
    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "open_panel", "panel_tab": "board" } }));
    let board_list = render_surface("c6");
    assert!(board_list.contains(r#"data-board-subview="list""#));
    assert!(board_list.contains(r#"data-board-subview="dag""#));
    assert!(!board_list.contains("ha-sb-dag-link"), "per-card topology link hidden in normal board list");

    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "set_board_subview", "subview": "dag" } }));
    let board_dag = render_surface("c6");
    assert!(board_dag.contains("ha-dag-panel"), "DAG sub-tab renders DAG panel");

    // 5. Switch to Debug mode -> reveals debug chrome across shell, stream, history, and board
    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "set_board_subview", "subview": "list" } }));
    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "set_debug_mode", "on": true } }));
    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "open_panel", "panel_tab": "session" } }));
    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "toggle_fold", "fold_key": "live_stream:task-fg-1" } }));
    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "toggle_scope_menu" } }));

    let c1_debug = render_surface("c1");
    assert!(c1_debug.contains("ha-debug-strip"), "debug strip rendered in debug mode");
    assert!(c1_debug.contains("pop-title-debug"), "debug section shown in scope menu");
    assert!(c1_debug.contains(r#"data-open-drawer="context""#));

    let c3_debug = render_surface("c3");
    assert!(c3_debug.contains("v2-live-inline-telemetry"), "inline telemetry visible in debug mode");
    assert!(c3_debug.contains("v2-live-inline-drill"), "inline trace link visible in debug mode");
    assert!(!c3_debug.contains(r#"class="v2-bg-tasks-bar""#), "debug mode shows tile grid directly");
    assert!(c3_debug.contains("v2-live-thinking"), "thinking stream visible when expanded in debug mode: {c3_debug}");
    assert!(c3_debug.contains("task-conclusion-banner"), "full conclusion banner restored in debug mode");
    assert!(c3_debug.contains("v2-live-step-ts"), "step timestamps restored in debug mode");

    dispatch(json!({ "cmd": "dispatch_action", "action": { "act": "open_panel", "panel_tab": "board" } }));
    let board_debug = render_surface("c6");
    assert!(board_debug.contains("ha-sb-dag-link"), "per-card topology link restored in debug mode");
}
