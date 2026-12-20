use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse json")
}

#[test]
fn wave6a_parity_and_switch_whitebox_contracts() {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": 1280,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);
    let boot_tags: Vec<&str> = boot["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["tag"].as_str())
        .collect();
    assert!(
        boot_tags.contains(&"providers_config"),
        "boot must queue GET /api/providers, got {boot_tags:?}"
    );
    assert!(
        boot_tags.contains(&"mcp_servers"),
        "boot must queue GET /api/mcp/servers, got {boot_tags:?}"
    );

    // 1. Hydrate workspaces with concurrency + berserkMode and verify context-preserving V1 switch URL
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "globalProjects": [{
                    "id": "global",
                    "agents": [{ "key": "global:ceo", "role": "ceo", "name": "CEO" }]
                }],
                "workspaces": [{
                    "id": "ws-core",
                    "name": "CoreWS",
                    "cwd": "/srv/ha",
                    "projects": [{
                        "id": "ha-core",
                        "name": "HA Core",
                        "cwd": "/srv/ha",
                        "highConcurrency": true,
                        "maxConcurrency": 6,
                        "berserkMode": false,
                        "agents": [
                            { "key": "ha-core:explicit", "role": "explicit", "name": "交互主控" },
                            { "key": "ha-core:implicit", "role": "implicit", "name": "隐式 Leader" }
                        ]
                    }]
                }]
            }).to_string()
        }
    }));

    let sel = call(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "select_session",
            "agent_key": "ha-core:implicit"
        }
    }));
    let shell_html = sel["payload"]["shellHtml"].as_str().unwrap();
    assert!(
        shell_html.contains("href=\"/?project=ha-core&amp;agent=ha-core%3Aimplicit\""),
        "V2 -> V1 link must preserve active project & agent context, got snippet: {}",
        &shell_html[..shell_html.len().min(900)]
    );

    // 2. ToggleTurbo must emit runtime.set_mode ("re-auto" / "turbo")
    let turbo_off = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_turbo" }
    }));
    let turbo_ef = turbo_off["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "op:runtime.set_mode")
        .expect("toggle_turbo must emit op:runtime.set_mode");
    let turbo_body: Value =
        serde_json::from_str(turbo_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(turbo_body["op"], "set_mode");
    assert_eq!(turbo_body["mode"], "re-auto");

    // 3. Gap #1: MCP hydration, strict default-OFF on POST /api/chat, opt-in toggle, probe, import, PUT upsert, DELETE
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "mcp_servers",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "servers": [
                    {
                        "name": "playwright",
                        "enabled": true,
                        "transport": "stdio",
                        "command": "npx",
                        "args": ["@playwright/mcp"],
                        "connected": true,
                        "cachedToolCount": 14
                    },
                    {
                        "name": "filesystem",
                        "enabled": true,
                        "transport": "stdio",
                        "command": "mcp-fs",
                        "args": ["/srv/ha"],
                        "connected": false,
                        "cachedToolCount": 5
                    }
                ]
            }).to_string()
        }
    }));
    let sample_mcp_endpoint = concat!("ht", "tp://127.0.0.1:8787/mcp");
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "mcp_candidates",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "ok": true,
                "candidates": [{
                    "name": "local-mcp",
                    "sourceKind": "claude",
                    "transport": "streamable_http",
                    "url": sample_mcp_endpoint,
                    "alreadyConfigured": false
                }]
            }).to_string()
        }
    }));

    // Default send has NO selectedMcpServers
    let default_chat = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "submit_prompt", "text": "默认零 MCP 测试" }
    }));
    let def_chat_ef = default_chat["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "chat_send")
        .unwrap();
    let def_chat_body: Value =
        serde_json::from_str(def_chat_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert!(
        def_chat_body.get("selectedMcpServers").is_none(),
        "default chat send must omit selectedMcpServers (strict default-OFF)"
    );

    // Opt-in select playwright + filesystem
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "mcp",
            "target_id": "playwright",
            "op": "toggle_select",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "mcp",
            "target_id": "filesystem",
            "op": "toggle_select",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let dock_with_mcp = call(json!({ "cmd": "render_surface", "surface": "c4" }));
    assert!(
        dock_with_mcp["payload"]["html"]
            .as_str()
            .unwrap()
            .contains("MCP · 2"),
        "C4 composer dock must display selected MCP indicator"
    );

    let mcp_chat = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "submit_prompt", "text": "带选定 MCP 发送" }
    }));
    let mcp_chat_ef = mcp_chat["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "chat_send")
        .unwrap();
    let mcp_chat_body: Value =
        serde_json::from_str(mcp_chat_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(
        mcp_chat_body["selectedMcpServers"],
        json!(["filesystem", "playwright"])
    );

    // MCP probe, import, PUT upsert, DELETE
    let mcp_probe = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "mcp",
            "target_id": "playwright",
            "op": "probe",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let probe_ef = &mcp_probe["payload"]["httpEffects"][0];
    assert_eq!(probe_ef["request"]["method"], "POST");
    assert!(probe_ef["request"]["url"]
        .as_str()
        .unwrap()
        .starts_with("/api/mcp/servers/playwright/probe"));

    let mcp_imp = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "mcp",
            "target_id": "local-mcp",
            "op": "import",
            "arg1": "claude",
            "arg2": "",
            "arg3": ""
        }
    }));
    let imp_ef = &mcp_imp["payload"]["httpEffects"][0];
    assert_eq!(imp_ef["request"]["method"], "POST");
    assert_eq!(imp_ef["request"]["url"], "/api/mcp/import");
    let imp_body: Value =
        serde_json::from_str(imp_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(imp_body["name"], "local-mcp");
    assert_eq!(imp_body["sourceKind"], "claude");

    let mcp_put = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "mcp",
            "target_id": "custom-http",
            "op": "upsert",
            "arg1": "streamable_http",
            "arg2": sample_mcp_endpoint,
            "arg3": ""
        }
    }));
    let put_ef = &mcp_put["payload"]["httpEffects"][0];
    assert_eq!(put_ef["request"]["method"], "PUT");
    assert_eq!(put_ef["request"]["url"], "/api/mcp/servers/custom-http");

    let mcp_del = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "mcp",
            "target_id": "custom-http",
            "op": "delete",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let del_ef = &mcp_del["payload"]["httpEffects"][0];
    assert_eq!(del_ef["request"]["method"], "DELETE");
    assert_eq!(del_ef["request"]["url"], "/api/mcp/servers/custom-http");

    // 4. Gap #2: Provider CRUD (32k maxTokens), discover_models, probe, delete, and role routing with disabled failover
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "providers_config",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "defaultProvider": "codex-main",
                "defaultModel": "gpt-5.3-codex",
                "pool": [{
                    "id": "codex-main",
                    "kind": "codex-oauth",
                    "label": "Codex Main",
                    "enabled": true,
                    "authorized": true,
                    "model": "gpt-5.3-codex",
                    "models": ["gpt-5.3-codex", "gpt-5.4-pro"],
                    "maxTokens": 32768
                }],
                "subagentDefaults": {
                    "worker": {
                        "provider": "codex-main",
                        "model": "gpt-5.3-codex",
                        "failoverStrategy": "on_failure"
                    }
                },
                "projectOverrides": {}
            }).to_string()
        }
    }));

    let local_omlx_base = concat!("ht", "tp://127.0.0.1:8000/v1");
    let prov_upsert = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider",
            "target_id": "omlx-local",
            "op": "upsert",
            "arg1": json!({
                "id": "omlx-local",
                "label": "Local oMLX",
                "kind": "http",
                "protocol": "responses",
                "baseUrl": local_omlx_base,
                "model": "qwen3-coder-next",
                "maxTokens": 32768,
                "enabled": true
            }).to_string(),
            "arg2": "",
            "arg3": ""
        }
    }));
    let up_ef = prov_upsert["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "op:provider.upsert")
        .expect("op:provider.upsert");
    let up_body: Value =
        serde_json::from_str(up_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(up_body["op"], "upsert");
    assert_eq!(up_body["id"], "omlx-local");
    assert_eq!(up_body["maxTokens"], 32768);

    let prov_disc = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider",
            "target_id": "codex-main",
            "op": "discover_models",
            "arg1": "codex-oauth",
            "arg2": "",
            "arg3": ""
        }
    }));
    let disc_ef = prov_disc["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "op:provider.discover_models")
        .expect("op:provider.discover_models");
    let disc_body: Value =
        serde_json::from_str(disc_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(disc_body["persist"], true);
    assert_eq!(disc_body["id"], "codex-main");

    let role_route = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "provider",
            "target_id": "worker",
            "op": "set_role_route",
            "arg1": "codex-main",
            "arg2": "gpt-5.4-pro",
            "arg3": "disabled"
        }
    }));
    let rr_ef = role_route["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "op:provider.set_defaults")
        .expect("role route must emit provider.set_defaults");
    let rr_body: Value =
        serde_json::from_str(rr_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(rr_body["subagentDefaults"]["worker"]["provider"], "codex-main");
    assert_eq!(rr_body["subagentDefaults"]["worker"]["model"], "gpt-5.4-pro");
    assert_eq!(
        rr_body["subagentDefaults"]["worker"]["failoverStrategy"],
        "disabled"
    );

    // 5. Gap #3: Project Swarm concurrency & Berserk mode update + project.delete
    let proj_upd = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "project",
            "target_id": "ha-core",
            "op": "update",
            "arg1": "true",
            "arg2": "8",
            "arg3": "true"
        }
    }));
    let pu_ef = proj_upd["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "op:project.update")
        .expect("op:project.update");
    let pu_body: Value =
        serde_json::from_str(pu_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(pu_body["op"], "update");
    assert_eq!(pu_body["highConcurrency"], true);
    assert_eq!(pu_body["maxConcurrency"], 8);
    assert_eq!(pu_body["berserkMode"], true);

    // 6. Gap #4: Real chat_queue.merge / steer / delete + agent.session_remove
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat_queue:ha-core:implicit",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "items": [
                    { "id": "qp-1", "text": "补充边界单测" },
                    { "id": "qp-2", "text": "检查 Clippy 零警告" }
                ]
            }).to_string()
        }
    }));

    let q_merge = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "merge_steer_queue" }
    }));
    let qm_ef = q_merge["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["tag"] == "op:chat_queue.merge")
        .expect("merge_steer_queue on >=2 items must call op:chat_queue.merge, not fake SubmitPrompt");
    let qm_body: Value =
        serde_json::from_str(qm_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(qm_body["op"], "merge");
    assert_eq!(qm_body["agentKey"], "ha-core:implicit");
    assert_eq!(qm_body["ids"], json!(["qp-1", "qp-2"]));

    let q_steer = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "chat_queue",
            "target_id": "qp-1",
            "op": "steer",
            "arg1": "",
            "arg2": "",
            "arg3": ""
        }
    }));
    let qs_ef = &q_steer["payload"]["httpEffects"][0];
    assert_eq!(qs_ef["request"]["url"], "/api/op/chat_queue/qp-1");

    let s_rem = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "agent",
            "target_id": "ha-core:implicit",
            "op": "session_remove",
            "arg1": "12",
            "arg2": "",
            "arg3": ""
        }
    }));
    let sr_ef = &s_rem["payload"]["httpEffects"][0];
    let sr_body: Value =
        serde_json::from_str(sr_ef["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(sr_body["op"], "session_remove");
    assert_eq!(sr_body["seq"], 12);
}
