//! Whitebox tests for V2 UI session/project/CEO provider override persistence and hydration.
//! Bug: BUG-2026-1221-PROVIDER-SESSION-OVERRIDE-AND-TASK-PRIORITY

use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse json")
}

fn ingest_http(tag: &str, body: Value) -> Value {
    let res = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": tag,
            "status_code": 200,
            "content_type": "application/json",
            "body": body.to_string()
        }
    }));
    assert_eq!(res["ok"], true, "ingest_http_response({tag}) failed: {res}");
    res
}

fn find_op_post_body(res: &Value, tag: &str) -> Value {
    let ef = res["payload"]["httpEffects"]
        .as_array()
        .expect("httpEffects array")
        .iter()
        .find(|e| e["tag"] == tag)
        .unwrap_or_else(|| panic!("missing httpEffect tag `{tag}` in: {res}"));
    serde_json::from_str(ef["request"]["bodyJson"].as_str().expect("bodyJson string")).unwrap()
}

#[test]
fn v2_project_session_and_ceo_provider_override_lifecycle() {
    call(json!({
        "cmd": "boot",
        "viewport_width_px": 1280,
        "live_sync": true
    }));

    // Hydrate workspaces so proj-alpha exists.
    ingest_http(
        "workspaces",
        json!({
            "workspaces": [{
                "id": "ws-1",
                "name": "Alpha",
                "cwd": "/tmp/alpha",
                "projects": [{ "id": "proj-alpha", "name": "Alpha" }]
            }]
        }),
    );

    // Hydrate providers config with NO project overrides.
    ingest_http(
        "providers_config",
        json!({
            "ok": true,
            "defaultProvider": "p1",
            "defaultModel": "m1",
            "pool": [
                { "id": "p1", "label": "P1", "kind": "http", "enabled": true, "models": ["m1", "m1b"] },
                { "id": "p2", "label": "P2", "kind": "http", "enabled": true, "models": ["m2", "m2b"] }
            ],
            "subagentDefaults": {
                "ceo": { "provider": "p1", "model": "m1" },
                "explicit": { "provider": "p1", "model": "m1" }
            },
            "projectOverrides": {}
        }),
    );

    // 1. Switch to proj-alpha and cycle provider -> must create project override without touching global default.
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-alpha" }
    }));
    let cycle_proj = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "cycle_provider" }
    }));
    assert_eq!(cycle_proj["ok"], true);
    let body = find_op_post_body(&cycle_proj, "op:provider.set_defaults");
    assert_eq!(body["projectId"], "proj-alpha");
    assert_eq!(body["defaultProvider"], "p2");
    assert_eq!(body["defaultModel"], "m2");
    assert_eq!(body["syncOpenSessionAgentKey"], "proj-alpha:explicit");

    // 2. Switch to CEO session (global:ceo) and cycle provider -> must update routingScope=ceo without projectId.
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_session", "agent_key": "global:ceo" }
    }));
    let cycle_ceo = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "cycle_provider" }
    }));
    assert_eq!(cycle_ceo["ok"], true);
    let ceo_body = find_op_post_body(&cycle_ceo, "op:provider.set_defaults");
    assert_eq!(ceo_body["routingScope"], "ceo");
    assert!(ceo_body.get("projectId").is_none());
    assert_eq!(ceo_body["syncOpenSessionAgentKey"], "global:ceo");

    // 3. Hydrate projectOverrides with defaultProvider/defaultModel and confirm C7 settings view renders it.
    ingest_http(
        "providers_config",
        json!({
            "ok": true,
            "defaultProvider": "p1",
            "defaultModel": "m1",
            "pool": [
                { "id": "p1", "label": "P1", "kind": "http", "enabled": true, "models": ["m1"] },
                { "id": "p2", "label": "P2", "kind": "http", "enabled": true, "models": ["m2"] }
            ],
            "subagentDefaults": {
                "ceo": { "provider": "p2", "model": "m2" }
            },
            "projectOverrides": {
                "proj-alpha": {
                    "defaultProvider": "p2",
                    "defaultModel": "m2",
                    "subagentDefaults": {}
                }
            }
        }),
    );

    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-alpha" }
    }));
    let nav_settings = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_server_settings_tab", "tab": "providers" }
    }));
    assert_eq!(nav_settings["ok"], true, "set_server_settings_tab failed: {nav_settings}");
    let settings_res = call(json!({ "cmd": "render_surface", "surface": "c7" }));
    assert_eq!(settings_res["ok"], true);
    let html = settings_res["payload"]["html"].as_str().unwrap_or("");
    assert!(
        html.contains("proj-alpha") && html.contains("v2-scope-dot"),
        "expected project override indicator visible in V2 settings C7 HTML: {html}"
    );
    assert!(
        html.contains("CEO 独立路由"),
        "expected CEO independent route summary visible in V2 settings C7 HTML"
    );
}
