use ha_ui::wasm_abi::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call_ui(payload: Value) -> Value {
    let raw = dispatch_ui_command_json(&payload.to_string());
    serde_json::from_str(&raw).expect("valid wasm ui json response")
}

#[test]
fn wave2_batch2_wasm_surfaces_and_icons_table_driven() {
    let boot = call_ui(json!({
        "cmd": "boot",
        "viewport_width_px": 1440,
        "live_sync": false
    }));
    assert_eq!(boot.get("ok").and_then(Value::as_bool), Some(true));

    for surface in [
        "shell",
        "c1",
        "spaces",
        "c2",
        "stream",
        "c3",
        "composer",
        "c4",
        "inject",
        "c4_drawer",
        "pulse",
        "c5",
        "panels",
        "c6",
        "settings",
        "c7",
    ] {
        let res = call_ui(json!({
            "cmd": "render_surface",
            "surface": surface
        }));
        assert_eq!(
            res.get("ok").and_then(Value::as_bool),
            Some(true),
            "surface `{surface}` should render"
        );
        let html = res
            .pointer("/payload/html")
            .and_then(Value::as_str)
            .unwrap_or("");
        assert!(!html.is_empty(), "surface `{surface}` html non-empty");
    }

    let bad_surface = call_ui(json!({
        "cmd": "render_surface",
        "surface": "non_existent_surface"
    }));
    assert_eq!(bad_surface.get("ok").and_then(Value::as_bool), Some(false));

    for dot in ["normal", "abnormal", "none"] {
        let icon = call_ui(json!({
            "cmd": "render_icon",
            "icon_key": "pulse",
            "size_px": 20,
            "dot": dot
        }));
        assert_eq!(icon.get("ok").and_then(Value::as_bool), Some(true));
        let svg = icon
            .pointer("/payload/svg")
            .and_then(Value::as_str)
            .unwrap_or("");
        assert!(svg.contains("<svg"), "dot `{dot}` svg valid");
    }
}

#[test]
fn wave2_batch2_store_action_decoder_and_table_transitions() {
    let boot = call_ui(json!({
        "cmd": "boot",
        "viewport_width_px": 1280,
        "live_sync": false
    }));
    assert_eq!(boot.get("ok").and_then(Value::as_bool), Some(true));

    let actions = [
        json!({ "act": "open_panel", "panel_tab": "dashboard" }),
        json!({ "act": "open_panel", "panel_tab": "usage" }),
        json!({ "act": "open_panel", "panel_tab": "approvals" }),
        json!({ "act": "open_panel", "panel_tab": "chat" }),
        json!({ "act": "open_preview", "kind": "context", "target": "ctx" }),
        json!({ "act": "open_preview", "kind": "workers_distribution", "target": "w" }),
        json!({ "act": "close_overlays" }),
        json!({ "act": "set_stats_range", "range": "7d" }),
        json!({ "act": "set_stats_breakdown_tab", "tab": "role" }),
        json!({ "act": "set_session_subview", "subview": "board" }),
        json!({ "act": "board_ui_control", "op": "set_comm_filter", "value": "coord" }),
        json!({ "act": "board_ui_control", "op": "back", "value": "" }),
        json!({ "act": "execute_slash", "command": "/new" }),
        json!({ "act": "close_new_session_dialog" }),
        json!({ "act": "toggle_remote_flag", "flag": "sandbox_fence" }),
        json!({ "act": "set_global_search_kind", "kind": "archived" }),
        json!({ "act": "set_mobile_exec_tab", "tab": "browser" }),
        json!({
            "act": "ingest_http_response",
            "tag": "ui_state",
            "status_code": 200,
            "content_type": "application/json",
            "body": "{}"
        }),
        json!({
            "act": "ingest_sse_event",
            "event_name": "heartbeat",
            "seq": 1,
            "data_json": "{}"
        }),
    ];

    for act in actions {
        let res = call_ui(json!({
            "cmd": "dispatch_action",
            "action": act
        }));
        assert_eq!(
            res.get("ok").and_then(Value::as_bool),
            Some(true),
            "action `{act}` failed: {res}"
        );
    }

    let unknown = call_ui(json!({
        "cmd": "dispatch_action",
        "action": { "act": "unknown_legacy_action_xyz" }
    }));
    assert_eq!(unknown.get("ok").and_then(Value::as_bool), Some(false));
}
