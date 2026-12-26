use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

#[test]
fn workspaces_panel_uses_interactive_dir_picker_without_redundant_crud_list() {
    let boot = dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}));
    assert_eq!(boot["ok"], true);

    dispatch(json!({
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
                            {"key": "proj-ha:explicit", "role": "explicit", "name": "交互 Agent"}
                        ]
                    }]
                }]
            }).to_string()
        }
    }));

    let open_ws = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "workspaces" },
        "include_shell_html": true
    }));
    assert_eq!(open_ws["ok"], true);
    let effects = open_ws["payload"]["httpEffects"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        effects.iter().any(|e| {
            e["tag"] == "fs_dirs"
                && e["request"]["url"]
                    .as_str()
                    .unwrap_or("")
                    .contains("/api/query/fs/dirs?path=%2FVolumes%2Fextension%2Fcode")
        }),
        "open_panel(workspaces) must emit fs_dirs GET effect for parent of existing workspace cwd; got {effects:?}"
    );
    let open_html = open_ws["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        !open_html.contains("已注册工作空间管理") && !open_html.contains("input-ws-update-name-"),
        "workspaces panel must not render redundant existing workspace CRUD list"
    );

    let hydrated = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "fs_dirs",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "current": "/Volumes/extension/code",
                "parent": "/Volumes/extension",
                "basename": "code",
                "exists": true,
                "dirs": [
                    { "name": "humanagent", "path": "/Volumes/extension/code/humanagent" },
                    { "name": "codex", "path": "/Volumes/extension/code/codex" }
                ]
            }).to_string()
        },
        "include_shell_html": true
    }));
    assert_eq!(hydrated["ok"], true);
    let html = hydrated["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(html.contains("ws-dir-list"), "must render .ws-dir-list directory list");
    assert!(
        html.contains(r#"data-browse-dir="/Volumes/extension/code/codex""#),
        "must render clickable browse button for codex folder"
    );
    assert!(
        html.contains(r#"data-quick-add-ws="/Volumes/extension/code/codex""#),
        "must render one-click add button for unregistered codex folder"
    );
    assert!(
        html.contains("已添加")
            && !html.contains(r#"data-quick-add-ws="/Volumes/extension/code/humanagent""#),
        "already-registered humanagent folder must show 已添加 instead of add button"
    );
    assert!(
        html.contains(r#"data-browse-dir="/Volumes/extension""#) && html.contains("上一级"),
        "must render parent directory button"
    );
    assert!(
        html.contains(r#"id="input-ws-dir-filter""#),
        "must render live folder filter input"
    );

    let filtered = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "filter_workspace_dirs", "query": "cod" },
        "include_shell_html": true
    }));
    assert_eq!(filtered["ok"], true);
    let f_html = filtered["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        f_html.contains(r#"data-browse-dir="/Volumes/extension/code/codex""#),
        "filtered view must keep matching codex folder"
    );
    assert!(
        !f_html.contains(r#"data-browse-dir="/Volumes/extension/code/humanagent""#),
        "filtered view must hide non-matching humanagent folder"
    );

    let browsed = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "browse_workspace_dir", "path": "/Volumes/extension/code/codex" }
    }));
    assert_eq!(browsed["ok"], true);
    let b_effects = browsed["payload"]["httpEffects"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        b_effects.iter().any(|e| {
            e["tag"] == "fs_dirs"
                && e["request"]["url"]
                    .as_str()
                    .unwrap_or("")
                    .contains("/api/query/fs/dirs?path=%2FVolumes%2Fextension%2Fcode%2Fcodex")
        }),
        "browse_workspace_dir must emit fs_dirs GET effect for target path; got {b_effects:?}"
    );
}
