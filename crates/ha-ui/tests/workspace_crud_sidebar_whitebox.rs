use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    serde_json::from_str(&dispatch_ui_command_json(&v.to_string())).expect("valid wasm json response")
}

fn seed_workspaces(name_locked: bool, project_name: &str) -> String {
    let ws = json!({
        "globalProjects": [{"id": "global", "name": "全局总控", "agents": [{"key": "global:ceo", "role": "ceo", "name": "CEO"}]}],
        "workspaces": [{
            "id": "ws-net",
            "name": "net-patrol",
            "cwd": "/root/net-patrol",
            "projects": [{
                "id": "proj-net",
                "name": project_name,
                "nameLocked": name_locked,
                "cwd": "/root/net-patrol",
                "agents": [
                    {"key": "proj-net:explicit", "role": "explicit", "name": "交互 Agent"},
                    {"key": "proj-net:implicit", "role": "implicit", "name": "后台编排"}
                ]
            }]
        }]
    });
    let boot = dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}));
    assert_eq!(boot["ok"], true);
    let resp = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": ws.to_string()
        },
        "include_shell_html": true
    }));
    resp["payload"]["shellHtml"].as_str().unwrap_or("").to_string()
}

#[test]
fn sidebar_project_row_exposes_inline_edit_and_delete_actions() {
    let html = seed_workspaces(false, "旧项目");
    assert!(
        html.contains(r#"data-sidebar-project-menu="proj-net""#),
        "sidebar project menu toggle missing"
    );
    let opened = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {"act": "toggle_fold", "fold_key": "proj_menu:proj-net"},
        "include_shell_html": true
    }));
    let html = opened["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        html.contains(r#"data-bop-form="sidebar-proj-update:proj-net""#),
        "sidebar project edit form missing: {html}"
    );
    assert!(
        html.contains(r#"data-bop="project:proj-net:delete""#),
        "sidebar project delete action missing"
    );
}

#[test]
fn locked_renamed_project_displays_its_own_name_in_sidebar() {
    let html = seed_workspaces(true, "新名字");
    assert!(html.contains("新名字"), "renamed locked project name must render in sidebar");
    assert!(
        !html.contains(">net-patrol<"),
        "workspace display name must not mask an explicitly renamed project"
    );
}
