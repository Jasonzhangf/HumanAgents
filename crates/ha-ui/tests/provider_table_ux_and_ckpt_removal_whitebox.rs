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

#[test]
fn v2_provider_effective_inheritance_tables_are_mece_disjoint_partitions() {
    use ha_ui::{
        V2RouteScopeKind, V2_PROVIDER_EFFECTIVE_EFFORT_TABLE, V2_PROVIDER_EFFECTIVE_FALLBACK_TABLE,
        V2_PROVIDER_EFFECTIVE_ROUTE_TABLE,
    };

    // 3 * 2^5 = 96 states for effective route table
    for scope in [
        V2RouteScopeKind::Global,
        V2RouteScopeKind::Ceo,
        V2RouteScopeKind::Project,
    ] {
        for is_default_row in [false, true] {
            for has_row_override in [false, true] {
                for proj_def_overrides_role in [false, true] {
                    for has_global_role in [false, true] {
                        for has_global_def in [false, true] {
                            let hits = V2_PROVIDER_EFFECTIVE_ROUTE_TABLE
                                .iter()
                                .filter(|r| {
                                    r.scope.is_none_or(|v| v == scope)
                                        && r.is_default_row.is_none_or(|v| v == is_default_row)
                                        && r.has_row_override.is_none_or(|v| v == has_row_override)
                                        && r.proj_def_overrides_role
                                            .is_none_or(|v| v == proj_def_overrides_role)
                                        && r.has_global_role.is_none_or(|v| v == has_global_role)
                                        && r.has_global_def.is_none_or(|v| v == has_global_def)
                                })
                                .count();
                            assert_eq!(
                                hits, 1,
                                "V2_PROVIDER_EFFECTIVE_ROUTE_TABLE must match 1 rule for scope={scope:?} def={is_default_row} row_ov={has_row_override} pdef_ov={proj_def_overrides_role} g_role={has_global_role} g_def={has_global_def}"
                            );
                        }
                    }
                }
            }
        }
    }

    // 2^4 = 16 states for effective effort table
    for is_project in [false, true] {
        for has_row_effort in [false, true] {
            for has_global_role_effort in [false, true] {
                for has_built_in_effort in [false, true] {
                    let hits = V2_PROVIDER_EFFECTIVE_EFFORT_TABLE
                        .iter()
                        .filter(|r| {
                            r.is_project.is_none_or(|v| v == is_project)
                                && r.has_row_effort.is_none_or(|v| v == has_row_effort)
                                && r.has_global_role_effort
                                    .is_none_or(|v| v == has_global_role_effort)
                                && r.has_built_in_effort.is_none_or(|v| v == has_built_in_effort)
                        })
                        .count();
                    assert_eq!(
                        hits, 1,
                        "V2_PROVIDER_EFFECTIVE_EFFORT_TABLE must match 1 rule for proj={is_project} row={has_row_effort} g_role={has_global_role_effort} bi={has_built_in_effort}"
                    );
                }
            }
        }
    }

    // 2^9 = 512 states for 4-tier effective fallback table
    for row_disabled in [false, true] {
        for row_has_fb in [false, true] {
            for is_default_row in [false, true] {
                for is_project in [false, true] {
                    for proj_def_disabled in [false, true] {
                        for proj_def_has_fb in [false, true] {
                            for g_role_disabled in [false, true] {
                                for g_role_has_fb in [false, true] {
                                    for g_def_has_fb in [false, true] {
                                        let hits = V2_PROVIDER_EFFECTIVE_FALLBACK_TABLE
                                            .iter()
                                            .filter(|r| {
                                                r.row_disabled.is_none_or(|v| v == row_disabled)
                                                    && r.row_has_fb.is_none_or(|v| v == row_has_fb)
                                                    && r.is_default_row.is_none_or(|v| v == is_default_row)
                                                    && r.is_project.is_none_or(|v| v == is_project)
                                                    && r.proj_def_disabled.is_none_or(|v| v == proj_def_disabled)
                                                    && r.proj_def_has_fb.is_none_or(|v| v == proj_def_has_fb)
                                                    && r.global_role_disabled.is_none_or(|v| v == g_role_disabled)
                                                    && r.global_role_has_fb.is_none_or(|v| v == g_role_has_fb)
                                                    && r.global_def_has_fb.is_none_or(|v| v == g_def_has_fb)
                                            })
                                            .count();
                                        assert_eq!(
                                            hits, 1,
                                            "V2_PROVIDER_EFFECTIVE_FALLBACK_TABLE must match 1 rule for r_dis={row_disabled} r_fb={row_has_fb} def={is_default_row} proj={is_project} pd_dis={proj_def_disabled} pd_fb={proj_def_has_fb} g_dis={g_role_disabled} g_fb={g_role_has_fb} gd_fb={g_def_has_fb}"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn v2_provider_routing_displays_effective_model_and_accurate_inheritance_origin() {
    call(json!({ "cmd": "boot", "viewport_width_px": 1280, "live_sync": true }));
    ingest_http(
        "workspaces",
        json!({
            "workspaces": [
                {
                    "id": "ws-ficlash",
                    "name": "FIClash",
                    "cwd": "/tmp/ficlash",
                    "projects": [{ "id": "proj-ficlash", "name": "FIClash" }]
                },
                {
                    "id": "ws-beta",
                    "name": "Beta",
                    "cwd": "/tmp/beta",
                    "projects": [{ "id": "proj-beta", "name": "Beta" }]
                }
            ]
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
                { "id": "omlx-local", "label": "Local oMLX", "kind": "http", "protocol": "responses", "baseUrl": "http://127.0.0.1:8000/v1", "enabled": true, "models": ["qwen3-coder-next", "qwen3-32b"] },
                { "id": "rcc-responses", "label": "RCC", "kind": "http", "protocol": "responses", "baseUrl": "http://127.0.0.1:4444", "enabled": true, "models": ["deepseek-v4.1-flash"] }
            ],
            "subagentDefaults": {
                "worker": {
                    "provider": "rcc-responses",
                    "model": "deepseek-v4.1-flash",
                    "effort": "high",
                    "fallbackProvider": "codex-main",
                    "fallbackModel": "gpt-5.3-codex",
                    "failoverStrategy": "on_failure"
                }
            },
            "projectOverrides": {
                "FIClash": {
                    "defaultProvider": "omlx-local",
                    "defaultModel": "qwen3-coder-next",
                    "subagentDefaults": {}
                }
            }
        }),
    );

    call(json!({ "cmd": "dispatch_action", "action": { "act": "set_settings_layer", "layer": "remote_server_and_providers" } }));
    call(json!({ "cmd": "dispatch_action", "action": { "act": "set_server_settings_tab", "tab": "providers" } }));

    // 1. Global scope shows resolved values and origins.
    let c7_global = render_surface("c7");
    assert!(c7_global.contains("codex-main / gpt-5.4"), "Global default must show resolved provider/model");
    assert!(c7_global.contains("全局默认"), "Global default row must show 全局默认 origin");
    assert!(c7_global.contains("继承全局默认"), "Unoverridden global role must show 继承全局默认");
    assert!(c7_global.contains("rcc-responses / deepseek-v4.1-flash"), "Global worker must show effective model");
    assert!(c7_global.contains("角色指定"), "Overridden global role must show 角色指定");

    // 2. CEO scope without override inherits global default.
    bop("provider_ui", "ceo", "set_scope", "", "", "");
    let c7_ceo = render_surface("c7");
    assert!(c7_ceo.contains("codex-main / gpt-5.4"), "CEO without override must resolve to global default");
    assert!(c7_ceo.contains("继承全局默认"), "CEO without override must label 继承全局默认");

    // 3. FIClash scope with name-keyed override having ONLY 项目默认:
    //    no duplicate pill, all unoverridden roles resolve to omlx-local / qwen3-coder-next + 继承项目默认.
    bop("provider_ui", "proj-ficlash", "set_scope", "", "", "");
    let c7_fi = render_surface("c7");
    assert!(!c7_fi.contains("项目 FIClash"), "Name-keyed projectOverride must not produce duplicate pill");
    assert!(c7_fi.contains(r#"v2-scope-dot"#), "FIClash pill must display override dot");
    assert!(c7_fi.contains("omlx-local / qwen3-coder-next"), "FIClash rows must show effective project default model");
    assert!(c7_fi.contains("项目默认"), "FIClash default row must show 项目默认 origin");
    assert!(c7_fi.contains("继承项目默认"), "FIClash non-overridden roles must show 继承项目默认");
    assert!(!c7_fi.contains(">继承全局<"), "Must not render vague bare 继承全局 label");
    assert!(c7_fi.contains("继承全局角色"), "FIClash worker effort must indicate 继承全局角色");
    assert!(c7_fi.contains("→ codex-main / gpt-5.3-codex"), "FIClash worker fallback must inherit global role fallback instead of auto-disabling");
    assert!(c7_fi.contains(r#"data-bop="provider_ui:fallback:open_cell" data-bop-arg1="default""#), "default row fallback must be clickable in V2");
    assert!(c7_fi.contains(r#"data-label="回退""#), "V2 table cells must include mobile data-label attributes");

    // Opening worker model picker shows accurate inherit preview target.
    bop("provider_ui", "model", "open_cell", "worker", "omlx-local", "");
    let c7_fi_picker = render_surface("c7");
    assert!(
        c7_fi_picker.contains("继承项目默认") && c7_fi_picker.contains("omlx-local / qwen3-coder-next"),
        "Picker inherit option must preview effective fallback target"
    );
    bop("provider_ui", "", "close_cell", "", "", "");

    // 4. Explicit project role override displays 项目角色指定.
    bop("provider", "proj-ficlash", "set_scoped_route", "task_review", "model", "codex-main|gpt-5.4");
    let c7_fi_role = render_surface("c7");
    assert!(c7_fi_role.contains("项目角色指定"), "Project role override must display 项目角色指定");

    // 5. Beta scope with NO override inherits global default (explicit) and global role (worker).
    bop("provider_ui", "proj-beta", "set_scope", "", "", "");
    let c7_beta = render_surface("c7");
    assert!(c7_beta.contains("codex-main / gpt-5.4"), "Beta default/explicit must resolve to global default");
    assert!(c7_beta.contains("继承全局默认"), "Beta default/explicit must label 继承全局默认");
    assert!(c7_beta.contains("rcc-responses / deepseek-v4.1-flash"), "Beta worker must resolve to global worker");
    assert!(c7_beta.contains("继承全局角色"), "Beta worker must label 继承全局角色");
    assert!(c7_beta.contains("→ codex-main / gpt-5.3-codex"), "Beta worker must inherit global fallback");
}
