use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(cmd: Value) -> Value {
    serde_json::from_str(&dispatch_ui_command_json(&cmd.to_string())).expect("valid UI response")
}

#[test]
fn bugs_panel_exposes_auto_dispatch_controls_and_persists_threshold() {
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
                "workspaces": [{
                    "id": "ws-auto",
                    "name": "Auto Workspace",
                    "cwd": "/repo/auto",
                    "projects": [{
                        "id": "proj-auto",
                        "name": "Auto Project",
                        "nameLocked": true,
                        "cwd": "/repo/auto",
                        "autoDispatchBugsEnabled": true,
                        "autoDispatchIdleThreshold": 7,
                        "autoDispatchCooldownSecs": 480,
                        "agents": [{
                            "key": "proj-auto:explicit",
                            "role": "explicit",
                            "name": "交互 Agent"
                        }]
                    }]
                }]
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "bugs",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "bugs": [{"bugId": "BUG-1", "severity": "P0", "title": "Probe", "source": "test", "status": "open"}],
                "autoDispatchStatus": {
                    "proj-auto": {
                        "enabled": true,
                        "inProgressCount": 2,
                        "configuredThreshold": 7,
                        "label": "处理中 2/7 · 即将补齐"
                    }
                }
            }).to_string()
        }
    }));
    dispatch(json!({"cmd": "dispatch_action", "action": {"act": "select_project", "project_id": "proj-auto"}}));
    dispatch(json!({"cmd": "dispatch_action", "action": {"act": "open_panel", "panel_tab": "bugs"}}));
    let rendered = dispatch(json!({"cmd": "render_surface", "surface": "c6"}));
    assert_eq!(rendered["ok"], true);
    let html = rendered["payload"]["html"].as_str().unwrap_or("");
    assert!(
        html.contains("Bug 空闲自动补齐派发"),
        "V2 Bugs panel must expose the restored auto-dispatch setting: {html}"
    );
    assert!(
        html.contains(r#"data-bop-form="project-auto-dispatch:proj-auto""#),
        "auto-dispatch save action missing: {html}"
    );
    assert!(
        html.contains(r#"id="input-auto-dispatch-enabled-proj-auto" checked"#),
        "enabled state must hydrate from workspace project: {html}"
    );
    assert!(
        html.contains(r#"id="input-auto-dispatch-threshold-proj-auto""#) && html.contains(r#"value="7""#),
        "threshold must hydrate from workspace project: {html}"
    );
    assert!(
        html.contains("处理中 2/7 · 即将补齐"),
        "auto-dispatch readiness status must be visible: {html}"
    );

    let update = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "project",
            "target_id": "proj-auto",
            "op": "auto_dispatch",
            "arg1": "true",
            "arg2": "12",
            "arg3": "600"
        }
    }));
    let effects = update["payload"]["httpEffects"].as_array().cloned().unwrap_or_default();
    assert!(
        effects.iter().any(|ef| {
            ef["request"]["url"].as_str().is_some_and(|u| u.contains("api/op/project/proj-auto"))
                && ef["request"]["bodyJson"].as_str().is_some_and(|b| {
                    b.contains("\"op\":\"update\"")
                        && b.contains("\"autoDispatchBugsEnabled\":true")
                        && b.contains("\"autoDispatchIdleThreshold\":12")
                        && b.contains("\"autoDispatchCooldownSecs\":600")
                })
        }),
        "saving auto-dispatch settings must call project.update, got: {effects:?}"
    );
}

