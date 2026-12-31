//! Whitebox reproduction & verification tests for the full-width Provider Workbench
//! (BUG-proj-787818a8-0249):
//! 1. Opening `providers` switches `active_center_tab` to `"providers"`, closes the narrow drawer,
//!    and mounts `#ha-provider-workspace` in center stage.
//! 2. Curating discovered models: auto-discover merges models into the draft without overwriting,
//!    deleting the default model reassigns `default_model`, and saving emits the exact pruned
//!    `models` array (no deleted-model resurrection).
//! 3. Independent per-model live probe: probing model A and model B produces isolated
//!    `Ok` / `Err` inline rows without clobbering one another.

use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call_abi(payload: Value) -> Value {
    let raw = dispatch_ui_command_json(&payload.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

fn boot_desktop_with_rcc_provider() {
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
            "tag": "providers_config",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "defaultProvider": "rcc-main",
                "defaultModel": "rcc-gpt-5.4",
                "pool": [{
                    "id": "rcc-main",
                    "kind": "http",
                    "label": "RCC Responses",
                    "enabled": true,
                    "protocol": "responses",
                    "baseUrl": "http://127.0.0.1:4444/v1",
                    "hasApiKey": true,
                    "model": "rcc-gpt-5.4",
                    "models": ["rcc-gpt-5.4", "rcc-legacy-drop"],
                    "maxTokens": 32768,
                    "firstResponseTimeoutMs": 90000
                }]
            }).to_string()
        }
    }));
}

#[test]
fn provider_workbench_opens_full_width_center_stage_and_closes_narrow_drawer() {
    boot_desktop_with_rcc_provider();

    let res = call_abi(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "set_server_settings_tab",
            "tab": "providers"
        }
    }));
    assert_eq!(res["ok"], true);
    let shell_html = res["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        shell_html.contains("data-center-stage-tab=\"providers\""),
        "providers must open on center stage, not cramped right drawer"
    );
    assert!(
        shell_html.contains("id=\"ha-provider-workspace\""),
        "center stage must render #ha-provider-workspace master-detail workbench"
    );
    assert!(
        !shell_html.contains("id=\"ha-active-drawer\""),
        "narrow right drawer must be closed (omitted) when entering Provider Workbench"
    );
}

#[test]
fn provider_workbench_discovers_prunes_default_model_and_emits_exact_models_array() {
    boot_desktop_with_rcc_provider();

    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_server_settings_tab", "tab": "providers" }
    }));

    // Trigger discover on draft (must use persist: false so user can curate before saving).
    let disc = call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "",
            "op": "discover_draft_models",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let disc_eff = disc["payload"]["httpEffects"]
        .as_array()
        .and_then(|arr| arr.iter().find(|e| e["tag"] == "op:provider.discover_models:editor"))
        .expect("expected op:provider.discover_models:editor HTTP effect");
    let disc_body: Value = serde_json::from_str(disc_eff["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(disc_body["persist"], false);

    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "op:provider.discover_models:editor",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "source": "endpoint",
                "models": ["rcc-gpt-5.4", "rcc-claude-sonnet", "rcc-bad-model", "rcc-legacy-drop"]
            }).to_string()
        }
    }));

    // Delete the current default model (`rcc-gpt-5.4`) and unwanted `rcc-legacy-drop`.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "",
            "op": "remove_model",
            "arg1": "rcc-gpt-5.4",
            "arg2": "",
            "arg3": ""
        }
    }));
    let after_del = call_abi(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "",
            "op": "remove_model",
            "arg1": "rcc-legacy-drop",
            "arg2": "",
            "arg3": ""
        }
    }));
    let html = after_del["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(!html.contains("data-probe-model=\"rcc-gpt-5.4\""));
    assert!(!html.contains("data-probe-model=\"rcc-legacy-drop\""));
    assert!(html.contains("data-probe-model=\"rcc-claude-sonnet\""));
    assert!(html.contains("data-probe-model=\"rcc-bad-model\""));

    // Save draft and verify emitted provider.upsert payload contains exact pruned models & new default model.
    let saved = call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "",
            "op": "save_draft",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let save_eff = saved["payload"]["httpEffects"]
        .as_array()
        .and_then(|arr| arr.iter().find(|e| e["tag"] == "op:provider.upsert"))
        .expect("expected op:provider.upsert HTTP effect");
    let save_body: Value = serde_json::from_str(save_eff["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(save_body["models"], json!(["rcc-claude-sonnet", "rcc-bad-model"]));
    assert_eq!(save_body["model"], "rcc-claude-sonnet");
    assert!(save_body.get("apiKey").is_none(), "empty apiKey must be omitted to keep saved key");
}

#[test]
fn provider_workbench_tracks_per_model_live_probe_results_independently() {
    boot_desktop_with_rcc_provider();
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_server_settings_tab", "tab": "providers" }
    }));
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "",
            "op": "add_model",
            "arg1": "rcc-bad-model",
            "arg2": "",
            "arg3": ""
        }
    }));

    let p1 = call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "rcc-gpt-5.4",
            "op": "probe_model",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let tag1 = p1["payload"]["httpEffects"]
        .as_array()
        .and_then(|arr| arr.iter().find(|e| e["tag"].as_str().is_some_and(|t| t.starts_with("op:provider.probe:"))))
        .expect("probe effect for rcc-gpt-5.4")["tag"]
        .as_str()
        .unwrap()
        .to_string();

    let p2 = call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "rcc-bad-model",
            "op": "probe_model",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let tag2 = p2["payload"]["httpEffects"]
        .as_array()
        .and_then(|arr| arr.iter().find(|e| e["tag"].as_str().is_some_and(|t| t.starts_with("op:provider.probe:"))))
        .expect("probe effect for rcc-bad-model")["tag"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(tag1, tag2, "concurrent per-model probes must carry distinct tags");

    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": tag1,
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "model": "rcc-gpt-5.4",
                "latencyMs": 142,
                "replyPreview": "OK"
            }).to_string()
        }
    }));
    let res = call_abi(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "ingest_http_response",
            "tag": tag2,
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": false,
                "model": "rcc-bad-model",
                "latencyMs": 88,
                "error": "[http_404] model rcc-bad-model not available"
            }).to_string()
        }
    }));
    let html = res["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(html.contains("可用 · 142ms"), "healthy model status must remain visible");
    assert!(html.contains("失败 · 88ms"), "failed model status must appear on failing row");
    assert!(html.contains("model rcc-bad-model not available"));
}

#[test]
fn provider_workbench_prepends_new_models_and_supports_remove_filtered() {
    boot_desktop_with_rcc_provider();
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_server_settings_tab", "tab": "providers" }
    }));

    let disc = call_abi(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "ingest_http_response",
            "tag": "op:provider.discover_models:editor",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "models": ["rcc-gpt-5.4", "rcc-new-top-1", "rcc-new-top-2"]
            }).to_string()
        }
    }));
    let html = disc["payload"]["shellHtml"].as_str().unwrap_or("");
    let pos_new1 = html.find("data-model-row=\"rcc-new-top-1\"").expect("new model row 1");
    let pos_new2 = html.find("data-model-row=\"rcc-new-top-2\"").expect("new model row 2");
    let pos_old = html.find("data-model-row=\"rcc-gpt-5.4\"").expect("existing model row");
    assert!(
        pos_new1 < pos_old && pos_new2 < pos_old,
        "newly discovered models must be prepended to the top of the model list"
    );
    assert!(html.contains("新拉取"), "newly discovered models must display 新拉取 badge");
    assert!(
        html.contains("data-morph-key=\"pw-del-rcc-new-top-1\""),
        "model row delete button must carry unique data-morph-key"
    );

    let filt = call_abi(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "model_filter",
            "op": "set_draft_field",
            "arg1": "rcc-new-top",
            "arg2": "",
            "arg3": ""
        }
    }));
    let filt_html = filt["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        filt_html.contains("provider_ui::remove_filtered_models"),
        "active model filter must render bulk delete-filtered button"
    );

    let after_del = call_abi(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "backend_op",
            "resource": "provider_ui",
            "target_id": "",
            "op": "remove_filtered_models",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let after_html = after_del["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(!after_html.contains("data-model-row=\"rcc-new-top-1\""));
    assert!(!after_html.contains("data-model-row=\"rcc-new-top-2\""));
    assert!(after_html.contains("data-model-row=\"rcc-gpt-5.4\""));
}
