use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

#[test]
fn all_rendered_codex_icons_use_24x24_hollow_stroke_svg_without_legacy_labels() {
    let boot = dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}));
    assert_eq!(boot["ok"], true);

    let ws = json!({
        "globalProjects": [{"id": "global", "name": "全局总控", "agents": [{"key": "global:ceo", "role": "ceo", "name": "CEO"}]}],
        "workspaces": [{
            "id": "ws-ha",
            "name": "humanagent",
            "cwd": "/Volumes/extension/code/humanagent",
            "projects": [{
                "id": "proj-ha",
                "name": "humanagent",
                "cwd": "/Volumes/extension/code/humanagent",
                "agents": [
                    {"key": "proj-ha:explicit", "role": "explicit", "name": "交互 Agent"},
                    {"key": "proj-ha:implicit", "role": "implicit", "name": "后台编排"}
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

    let tasks = json!({
        "tasks": [
            {
                "taskId": "t-imp",
                "projectId": "proj-ha",
                "agentKey": "proj-ha:implicit",
                "title": "图标表重构",
                "status": "running",
                "stage": "in_progress",
                "createdAt": "2026-12-24T08:00:00Z",
                "updatedAt": "2026-12-24T08:05:00Z"
            },
            {
                "taskId": "t-wrk",
                "parentTaskId": "t-imp",
                "projectId": "proj-ha",
                "agentKey": "proj-ha:implicit",
                "subagentRole": "worker",
                "title": "SVG 替换",
                "status": "running",
                "stage": "in_progress",
                "createdAt": "2026-12-24T08:01:00Z",
                "updatedAt": "2026-12-24T08:05:00Z"
            }
        ]
    });
    let out = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": tasks.to_string()
        },
        "include_shell_html": true
    }));
    let html = out["payload"]["shellHtml"].as_str().unwrap_or("");

    assert!(
        html.contains(r#"viewBox="0 0 24 24""#)
            && html.contains(r#"stroke="currentColor""#)
            && html.contains(r#"stroke-linecap="round""#)
            && html.contains(r#"stroke-linejoin="round""#),
        "shell must render 24x24 rounded currentColor Codex SVGs"
    );
    assert!(
        !html.contains(r#"viewBox="0 0 20 20""#),
        "shell must not emit legacy 20x20 icons"
    );
    assert!(
        html.contains(r#"id="btn-theme-toggle""#)
            && html.contains(r#"data-icon="act_theme""#)
            && !html.contains("◐ 主题"),
        "theme toggle must be icon-only with act_theme"
    );
    assert!(
        html.contains(r#"id="btn-tr-settings""#)
            && html.contains(r#"data-icon="sys_gear""#)
            && !html.contains("⚙ 系统设置"),
        "settings button must be icon-only with sys_gear"
    );
    assert!(
        html.contains(r#"id="btn-scope-trigger""#)
            && html.contains(r#"id="btn-open-search""#)
            && html.contains(r#"data-icon="tool_search""#),
        "single-row top bar must expose scope trigger and search button with Codex icon"
    );
    let scope_open = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_scope_menu" },
        "include_shell_html": true
    }));
    let scope_html = scope_open["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        scope_html.contains(r#"id="ha-scope-menu""#)
            && scope_html.contains(r#"data-center-tab="session""#)
            && scope_html.contains(r#"data-center-tab="board""#)
            && scope_html.contains(r#"data-open-drawer="mobile_exec""#)
            && scope_html.contains(r#"data-ui-act="open-project-search""#),
        "scope menu popover must expose Session, Board, Mobile Exec, and project search entries: {scope_html}"
    );
    let closed = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_scope_menu" }
    }));
    assert_eq!(closed["ok"], true);
    assert!(
        html.contains(r#"data-icon="agent_ceo""#)
            && html.contains(r#"data-icon="act_folder""#)
            && html.contains(r#"data-icon="act_more""#),
        "Sessions sidebar must render CEO, project folder and project menu icons"
    );
    assert!(
        !html.to_ascii_lowercase().contains("#3b82f6"),
        "icons must never emit blue #3b82f6"
    );

    let panel_out = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "overview" },
        "include_shell_html": true
    }));
    let panel_html = panel_out["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        panel_html.contains(r#"data-icon="p_overview""#)
            && panel_html.contains(r#"viewBox="0 0 24 24""#),
        "dashboard and overview panel must render Codex icons"
    );
}
