use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse json")
}

#[test]
fn p0_live_parity_whitebox_contracts() {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": 1280,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);

    // P0-1: Multi-image upload to POST /api/chat must serialize ImageAttachment { mimeType, dataUrl }
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "attach_image",
            "media_type": "image/png",
            "data_base64": "data:image/png;base64,iVBORw0KGgo="
        }
    }));
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "attach_image",
            "media_type": "image/jpeg",
            "data_base64": "/9j/4AAQ"
        }
    }));
    let chat_res = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "submit_prompt",
            "text": "核对两张截图"
        }
    }));
    let chat_ef = chat_res["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "chat_send")
        .expect("chat_send effect");
    let chat_body: Value =
        serde_json::from_str(chat_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(chat_body["images"][0]["mimeType"], "image/png");
    assert_eq!(
        chat_body["images"][0]["dataUrl"],
        "data:image/png;base64,iVBORw0KGgo="
    );
    assert!(chat_body["images"][0].get("mediaType").is_none());
    assert_eq!(chat_body["images"][1]["mimeType"], "image/jpeg");
    assert_eq!(
        chat_body["images"][1]["dataUrl"],
        "data:image/jpeg;base64,/9j/4AAQ"
    );

    // P0-2: Switching default provider must send `defaultProvider` (not `defaultProviderId`)
    let prov_res = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider",
            "target_id": "codex-main",
            "op": "set_defaults",
            "arg1": "gpt-5.3-codex",
            "arg2": "",
            "arg3": ""
        }
    }));
    let prov_ef = prov_res["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "op:provider.set_defaults")
        .expect("provider.set_defaults effect");
    let prov_body: Value =
        serde_json::from_str(prov_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(prov_body["defaultProvider"], "codex-main");
    assert_eq!(prov_body["defaultModel"], "gpt-5.3-codex");
    assert!(prov_body.get("defaultProviderId").is_none());

    // P0-3: Ticket creation must render `<select id="input-ticket-kind">`, send mandatory `kind`,
    // and never fake optimistic `"NEW"` ticket rows before HTTP 200.
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "open_panel",
            "panel_tab": "tickets"
        }
    }));
    let panels_before = call(json!({ "cmd": "render_surface", "surface": "c6" }));
    let panels_before_html = panels_before["payload"]["html"].as_str().unwrap();
    assert!(
        panels_before_html.contains("id=\"input-ticket-kind\""),
        "tickets panel must render kind selector"
    );

    let tkt_res = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "agent",
            "target_id": "local",
            "op": "add_ticket",
            "arg1": "修复多图上传 422",
            "arg2": "bug",
            "arg3": ""
        }
    }));
    let tkt_ef = tkt_res["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "op:agent.add_ticket")
        .expect("agent.add_ticket effect");
    let tkt_body: Value =
        serde_json::from_str(tkt_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(tkt_body["title"], "修复多图上传 422");
    assert_eq!(tkt_body["kind"], "bug");
    let panels_after = call(json!({ "cmd": "render_surface", "surface": "c6" }));
    assert!(
        !panels_after["payload"]["html"]
            .as_str()
            .unwrap()
            .contains("NEW · 修复多图上传 422"),
        "live mode must not insert fake optimistic NEW ticket before backend HTTP 200"
    );

    // P0-4: SSE events must route to their specific domain instead of firing 3-GET storms
    let sse_chat = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 101,
            "data_json": "{\"kind\":\"chat.message\",\"agentKey\":\"global:ceo\"}"
        }
    }));
    let chat_tags: Vec<&str> = sse_chat["payload"]["httpEffects"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|e| e["tag"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(chat_tags, vec!["chat:global:ceo"]);

    let sse_task = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 102,
            "data_json": "{\"kind\":\"task.updated\",\"task\":{\"taskId\":\"t-1\",\"title\":\"inline upsert\",\"status\":\"running\"}}"
        }
    }));
    let task_tags: Vec<&str> = sse_task["payload"]["httpEffects"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|e| e["tag"].as_str()).collect())
        .unwrap_or_default();
    assert!(
        task_tags.iter().all(|t| *t == "chat:global:ceo"),
        "inline task snapshot SSE must upsert directly without 3-GET storm (chat refresh allowed while submission is pending), got {task_tags:?}"
    );

    // P0-5: Settings permissions must query daemon/permissions (zero hardcoded 已授权),
    // sandbox_fence must emit PUT /api/safety-guard, rollback_lkg fake button must not exist,
    // and empty Diff drawer must not fabricate mock diff lines.
    let open_safety = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "set_server_settings_tab",
            "tab": "safety"
        }
    }));
    let safety_effects = open_safety["payload"]["httpEffects"].as_array().unwrap();
    assert!(
        safety_effects.iter().any(|e| e["tag"] == "daemon_permissions"
            && e["request"]["url"] == "/api/query/daemon/permissions"),
        "opening safety settings must query /api/query/daemon/permissions"
    );
    let safety_unhydrated = call(json!({ "cmd": "render_surface", "surface": "c7" }));
    assert!(
        !safety_unhydrated["payload"]["html"]
            .as_str()
            .unwrap()
            .contains("已授权"),
        "unhydrated live safety settings must never hardcode 已授权"
    );

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "daemon_permissions",
            "status_code": 200,
            "content_type": "application/json",
            "body": "{\"ok\":true,\"anyNeedsRestart\":false,\"items\":[{\"id\":\"full_disk_access\",\"name\":\"完全磁盘访问 (Full Disk Access)\",\"required\":true,\"status\":\"missing\",\"needsRestart\":false,\"canActivate\":true,\"reason\":\"未授予 TCC 权限\"}]}"
        }
    }));
    let safety_hydrated = call(json!({ "cmd": "render_surface", "surface": "c7" }));
    let sh_html = safety_hydrated["payload"]["html"].as_str().unwrap();
    assert!(sh_html.contains("完全磁盘访问 (Full Disk Access)"));
    assert!(sh_html.contains("daemon:full_disk_access:permission_activate"));

    let fence_res = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "toggle_remote_flag",
            "flag": "sandbox_fence"
        }
    }));
    let sg_ef = fence_res["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "put:safety_guard")
        .expect("PUT /api/safety-guard effect");
    assert_eq!(sg_ef["request"]["method"], "PUT");
    assert_eq!(sg_ef["request"]["url"], "/api/safety-guard");

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "set_server_settings_tab",
            "tab": "ota"
        }
    }));
    let ota_surface = call(json!({ "cmd": "render_surface", "surface": "c7" }));
    assert!(
        !ota_surface["payload"]["html"]
            .as_str()
            .unwrap()
            .contains("data-remote-flag=\"rollback_lkg\""),
        "ota settings must not render fake memory-only rollback_lkg button"
    );

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "open_preview",
            "kind": "changes_diff",
            "target": "latest"
        }
    }));
    let diff_surface = call(json!({ "cmd": "render_surface", "surface": "c6" }));
    assert!(
        !diff_surface["payload"]["html"]
            .as_str()
            .unwrap()
            .contains("mock_only_demo_projection"),
        "empty diff drawer must not fabricate mock diff lines"
    );
}
