use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

fn boot_project_tm() {
    let boot = dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}));
    assert_eq!(boot["ok"], true);
    let ws = json!({
        "globalProjects": [{"id": "global", "name": "全局总控", "agents": [{"key": "global:ceo", "role": "ceo", "name": "CEO"}]}],
        "workspaces": [{
            "id": "ws-tm",
            "name": "HumanAgent",
            "cwd": "/srv/humanagent",
            "projects": [{
                "id": "proj-tm",
                "name": "HumanAgent",
                "cwd": "/srv/humanagent",
                "agents": [
                    {"key": "proj-tm:explicit", "role": "explicit", "name": "交互"},
                    {"key": "proj-tm:implicit", "role": "implicit", "name": "后台编排"},
                    {"key": "proj-tm:tech_master", "role": "tech_master", "name": "技术大师"}
                ]
            }]
        }]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": ws.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-tm" }
    }));
}

fn render_surface(surface: &str) -> String {
    dispatch(json!({ "cmd": "render_surface", "surface": surface }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[test]
fn persistent_mode_switch_renders_in_pinned_tabs_and_composer_and_toggles_submit_payload() {
    boot_project_tm();

    // Pinned .session-view-tabs bar (outside scrollable #chat-feed / .scene-head) has the switch
    let c3 = render_surface("c3");
    let before_feed = c3.split(r#"id="chat-feed""#).next().unwrap_or("");
    assert!(
        before_feed.contains(r#"class="v2-mode-switch""#)
            && before_feed.contains(r#"data-set-agent-mode="normal""#)
            && before_feed.contains(r#"data-set-agent-mode="tech_master""#),
        "pinned session-view-tabs must expose always-visible mode switcher outside chat-feed: {before_feed}"
    );

    // Composer toolbar (c4) shows current mode dropdown directly (never "切技术大师")
    let c4_off = render_surface("c4");
    assert!(
        c4_off.contains(r#"id="btn-composer-mode""#)
            && c4_off.contains(r#"composer-mode-toggle"#)
            && c4_off.contains(r#"data-ui-act="toggle-composer-mode""#)
            && c4_off.contains("交互 Agent")
            && !c4_off.contains("切技术大师")
            && !c4_off.contains(r#"id="ha-composer-mode-pop""#),
        "composer toolbar must display current mode dropdown when closed: {c4_off}"
    );

    // Open popover -> shows both selectable modes with current checked
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_composer_mode" }
    }));
    let c4_open = render_surface("c4");
    assert!(
        c4_open.contains(r#"id="ha-composer-mode-pop""#)
            && c4_open.contains(r#"aria-checked="true" data-set-agent-mode="normal""#)
            && c4_open.contains(r#"aria-checked="false" data-set-agent-mode="tech_master""#),
        "open mode popover must expose both roles with aria-checked state: {c4_open}"
    );

    // Toggle ON -> closes popover, shows active "技术大师", emits agentMode: tech_master on submit
    let on = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_tech_master_mode", "enabled": true }
    }));
    assert_eq!(on["payload"]["activeTechMasterMode"], true);
    let c4_on = render_surface("c4");
    assert!(
        c4_on.contains(r#"composer-mode-toggle is-active"#)
            && c4_on.contains("技术大师")
            && !c4_on.contains("切技术大师")
            && !c4_on.contains(r#"id="ha-composer-mode-pop""#),
        "composer toolbar must close popover and show active 技术大师 mode: {c4_on}"
    );

    // Open popover again -> close_transient_popovers dismisses it
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_composer_mode" }
    }));
    assert!(render_surface("c4").contains(r#"id="ha-composer-mode-pop""#));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "close_transient_popovers" }
    }));
    assert!(!render_surface("c4").contains(r#"id="ha-composer-mode-pop""#));
    let submit_on = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "submit_prompt", "text": "检查架构" }
    }));
    let body_on = submit_on["payload"]["httpEffects"][0]["request"]["bodyJson"]
        .as_str()
        .unwrap_or("");
    assert!(
        body_on.contains(r#""agentMode":"tech_master""#),
        "submit in tech_master mode must include agentMode=tech_master, got: {body_on}"
    );

    // Toggle OFF -> omits agentMode on submit
    let off = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_tech_master_mode", "enabled": false }
    }));
    assert_eq!(off["payload"]["activeTechMasterMode"], false);
    let submit_off = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "submit_prompt", "text": "普通提问" }
    }));
    let body_off = submit_off["payload"]["httpEffects"][0]["request"]["bodyJson"]
        .as_str()
        .unwrap_or("");
    assert!(
        !body_off.contains("agentMode"),
        "submit in normal mode must omit agentMode, got: {body_off}"
    );
}

#[test]
fn legacy_tech_master_session_can_switch_back_to_normal_interactive_mode() {
    boot_project_tm();
    let enter_legacy = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_session", "agent_key": "proj-tm:tech_master" }
    }));
    assert_eq!(enter_legacy["payload"]["activeAgentKey"], "proj-tm:tech_master");
    assert_eq!(enter_legacy["payload"]["activeTechMasterMode"], true);

    let exit_legacy = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "set_tech_master_mode", "enabled": false }
    }));
    assert_eq!(exit_legacy["payload"]["activeAgentKey"], "proj-tm:explicit");
    assert_eq!(exit_legacy["payload"]["activeTechMasterMode"], false);
}
