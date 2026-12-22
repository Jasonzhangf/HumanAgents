//! Whitebox tests for V2 table-selection minimal provider config (auto-save)
//! and removal of right-side Checkpoint display.
//! Bug: BUG-2026-1221-PROVIDER-TABLE-UX-AND-REMOVE-RIGHT-CKPT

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

fn render_surface(surface: &str) -> String {
    let res = call(json!({ "cmd": "render_surface", "surface": surface }));
    assert_eq!(res["ok"], true, "render_surface({surface}) failed: {res}");
    res["payload"]["html"].as_str().unwrap_or("").to_string()
}

fn bop(resource: &str, target_id: &str, op: &str, arg1: &str, arg2: &str, arg3: &str) -> Value {
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": resource,
            "target_id": target_id,
            "op": op,
            "arg1": arg1,
            "arg2": arg2,
            "arg3": arg3
        }
    }))
}

#[test]
fn v2_provider_tables_form_complete_disjoint_partitions() {
    use ha_ui::{
        V2_PROVIDER_EFFORT_TABLE, V2_PROVIDER_FALLBACK_DISPLAY_TABLE, V2_PROVIDER_ROLE_TABLE,
        V2_PROVIDER_SUB_TAB_TABLE,
    };

    assert_eq!(V2_PROVIDER_SUB_TAB_TABLE.len(), 2);
    assert_eq!(V2_PROVIDER_SUB_TAB_TABLE[0].key, "routing");
    assert_eq!(V2_PROVIDER_SUB_TAB_TABLE[1].key, "pool");

    assert!(V2_PROVIDER_ROLE_TABLE.iter().any(|r| r.key == "worker" && r.is_primary));
    assert!(V2_PROVIDER_ROLE_TABLE.iter().any(|r| r.key == "memory_review" && !r.is_primary));
    assert!(V2_PROVIDER_EFFORT_TABLE.iter().any(|r| r.value.is_empty()));

    // Disjoint partition over (is_disabled, has_fallback).
    for is_disabled in [false, true] {
        for has_fallback in [false, true] {
            let hits = V2_PROVIDER_FALLBACK_DISPLAY_TABLE
                .iter()
                .filter(|r| {
                    r.is_disabled.is_none_or(|v| v == is_disabled)
                        && r.has_fallback.is_none_or(|v| v == has_fallback)
                })
                .count();
            assert_eq!(
                hits, 1,
                "V2_PROVIDER_FALLBACK_DISPLAY_TABLE must match 1 row for disabled={is_disabled} has_fb={has_fallback}"
            );
        }
    }
}

#[test]
fn v2_provider_settings_defaults_to_minimal_routing_table_with_autosave_and_compact_pool() {
    call(json!({ "cmd": "boot", "viewport_width_px": 1280, "live_sync": true }));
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
    ingest_http(
        "providers_config",
        json!({
            "ok": true,
            "defaultProvider": "codex-main",
            "defaultModel": "gpt-5.4",
            "pool": [
                { "id": "codex-main", "label": "Codex", "kind": "codex-oauth", "protocol": "codex-responses", "enabled": true, "models": ["gpt-5.4", "gpt-5.3-codex"] },
                { "id": "omlx-local", "label": "Local oMLX", "kind": "http", "protocol": "responses", "baseUrl": "http://127.0.0.1:8000/v1", "enabled": true, "models": ["qwen3-coder-next", "qwen3-32b"] }
            ],
            "subagentDefaults": {
                "ceo": { "provider": "codex-main", "model": "gpt-5.4" },
                "worker": { "provider": "omlx-local", "model": "qwen3-coder-next", "effort": "high" }
            },
            "projectOverrides": {
                "proj-alpha": {
                    "defaultProvider": "omlx-local",
                    "defaultModel": "qwen3-coder-next",
                    "subagentDefaults": {}
                }
            }
        }),
    );

    call(json!({ "cmd": "dispatch_action", "action": { "act": "set_settings_layer", "layer": "remote_server_and_providers" } }));
    call(json!({ "cmd": "dispatch_action", "action": { "act": "set_server_settings_tab", "tab": "providers" } }));

    // 1. Defaults to minimal routing table with scope pills, primary roles, collapsed secondary roles,
    //    and NO manual text boxes or duplicated 262K context / Turbo card.
    let c7 = render_surface("c7");
    assert!(c7.contains("v2-prov-table"), "C7 providers must default to routing table");
    assert!(c7.contains("全局") && c7.contains("CEO") && c7.contains("Alpha"));
    assert!(c7.contains("更多角色"), "Secondary roles must be collapsed behind 更多角色");
    assert!(!c7.contains("input-role-prov"), "Manual Provider ID input must be removed");
    assert!(!c7.contains("input-role-model"), "Manual Model ID input must be removed");
    assert!(!c7.contains("上下文窗口占用"), "262K context card must not duplicate inside C7 provider settings");
    assert!(!c7.contains("Turbo 极速执行模式"), "Turbo toggle must not duplicate inside C7 provider settings");

    // 2. Clicking a model cell opens inline 2-column Provider | Model picker.
    bop("provider_ui", "model", "open_cell", "worker", "omlx-local", "");
    let c7_picker = render_surface("c7");
    assert!(c7_picker.contains("v2-prov-picker-grid"), "Opening model cell must show 2-column table picker");
    assert!(c7_picker.contains("qwen3-32b"));

    // 3. Picking a model auto-saves immediately via op:provider.set_defaults.
    let save_res = bop("provider", "global", "set_scoped_route", "worker", "model", "omlx-local|qwen3-32b");
    let eff = save_res["payload"]["httpEffects"]
        .as_array()
        .expect("httpEffects")
        .iter()
        .find(|e| e["tag"] == "op:provider.set_defaults")
        .expect("Auto-save must emit op:provider.set_defaults immediately");
    let body: Value = serde_json::from_str(eff["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(body["subagentDefaults"]["worker"]["provider"], "omlx-local");
    assert_eq!(body["subagentDefaults"]["worker"]["model"], "qwen3-32b");

    // 4. Switching to pool tab renders compact 5-column table and collapsed advanced editor on + 添加.
    bop("provider_ui", "pool", "set_tab", "", "", "");
    let c7_pool = render_surface("c7");
    assert!(c7_pool.contains("v2-prov-pool-table"), "Pool tab must render compact table");
    assert!(c7_pool.contains("codex-main") && c7_pool.contains("omlx-local"));

    bop("provider_ui", "pool_add", "open_cell", "", "", "");
    let c7_add = render_surface("c7");
    assert!(c7_add.contains(r#"data-bop-form="provider-upsert""#));
    assert!(c7_add.contains("高级选项"));

    // 5. C4 composer inject drawer also renders the 2-column table picker.
    call(json!({ "cmd": "dispatch_action", "action": { "act": "route", "action_key": "nav.composer_inject" } }));
    let c1 = render_surface("c1");
    assert!(c1.contains("v2-prov-picker-grid"), "Composer inject drawer must render 2-column table picker");

    // 6. C5 right-side drawer omits the removed three-layer Checkpoint section.
    let c5 = render_surface("c5");
    assert!(!c5.contains("纵向三层 Checkpoint"), "Right-side Checkpoint tree must be removed from C5");
    assert!(!c5.contains("L2 · 已废弃分支"), "Abandoned checkpoint branch tree must be removed from C5");
    assert!(c5.contains("Prompt 上下文透视"), "Context inspection remains intact");
}
