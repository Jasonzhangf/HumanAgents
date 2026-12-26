use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

#[test]
fn sidebar_new_workspace_entry_form_order_and_open_panel_navigation() {
    // 1. Hydrate global + 1 workspace/project + 1 running task at desktop width.
    let boot = dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}));
    assert_eq!(boot["ok"], true);
    let hydrated = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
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
            }).to_string()
        },
        "include_shell_html": true
    }));
    let shell_html = hydrated["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        shell_html.contains(r#"<button type="button" class="sb-new-ws-btn" data-goto-panel="workspaces""#),
        "Sessions sidebar must render labeled .sb-new-ws-btn button targeting workspaces panel"
    );
    assert!(
        shell_html.contains(r#"data-icon="act_plus""#) && shell_html.contains(">New Workspace</span>"),
        "New Workspace button must include act_plus icon and visible New Workspace text"
    );

    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasks": [{
                    "taskId": "t-drill-ws",
                    "projectId": "proj-ha",
                    "agentKey": "proj-ha:implicit",
                    "title": "运行中任务",
                    "status": "running",
                    "stage": "in_progress",
                    "createdAt": "2026-12-25T08:00:00Z",
                    "updatedAt": "2026-12-25T08:05:00Z"
                }]
            }).to_string()
        }
    }));

    // 2. Drill into task, then open workspaces panel -> must exit drill and place creation form first.
    let drilled = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "drill_task", "task_id": "t-drill-ws" },
        "include_shell_html": true
    }));
    assert_eq!(drilled["ok"], true);

    let ws_out = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "workspaces" },
        "include_shell_html": true
    }));
    assert_eq!(ws_out["ok"], true);
    let ws_html = ws_out["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        ws_html.contains(r#"data-center-stage-tab="workspaces""#),
        "open_panel(workspaces) from ImplicitReadonlyDrill must exit drill and show workspaces panel"
    );
    let create_heading_pos = ws_html
        .find("注册新工作空间 (Workspace)")
        .expect("workspaces panel must contain 注册新工作空间 (Workspace) heading");
    let create_pos = ws_html
        .find(r#"id="input-ws-cwd""#)
        .expect("workspaces panel must contain input-ws-cwd");
    let list_pos = ws_html
        .find("已注册工作空间管理与项目 CRUD")
        .expect("workspaces panel must contain 已注册工作空间管理与项目 CRUD heading");
    assert!(
        create_heading_pos < list_pos && create_pos < list_pos,
        "workspace creation form must appear before existing registered workspace CRUD cards"
    );

    // 3. Mobile viewport: open left sidebar overlay, then open workspaces panel -> overlay must close.
    let boot_mobile = dispatch(json!({"cmd": "boot", "viewport_width_px": 392, "live_sync": true}));
    assert_eq!(boot_mobile["ok"], true);
    let open_left = dispatch(json!({
        "cmd": "navigate",
        "action_key": "nav.left_spaces",
        "include_shell_html": true
    }));
    assert_eq!(open_left["ok"], true);
    let open_left_html = open_left["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        !open_left_html.contains(r#"class="sidebar ha-left-column is-sheet-open collapsed" id="ha-left-space-slot""#),
        "nav.left_spaces on mobile must open the left sidebar overlay"
    );

    let mobile_ws = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "workspaces" },
        "include_shell_html": true
    }));
    assert_eq!(mobile_ws["ok"], true);
    let mobile_ws_html = mobile_ws["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        mobile_ws_html.contains(r#"data-center-stage-tab="workspaces""#),
        "mobile open_panel(workspaces) must render workspaces panel"
    );
    assert!(
        mobile_ws_html.contains(r#"class="sidebar ha-left-column is-sheet-open collapsed" id="ha-left-space-slot""#),
        "mobile open_panel(workspaces) must close the left sidebar overlay"
    );
}
