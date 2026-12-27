use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

fn ingest_workspaces() {
    let ws = json!({
        "globalProjects": [{
            "id": "global",
            "name": "全局总控",
            "agents": [{"key": "global:ceo", "role": "ceo", "name": "CEO"}]
        }],
        "workspaces": [{
            "id": "ws-ha",
            "name": "humanagent",
            "cwd": "/tmp/ha",
            "projects": [
                {
                    "id": "proj-ha",
                    "name": "HumanAgent",
                    "cwd": "/tmp/ha",
                    "agents": [{"key": "proj-ha:explicit", "role": "explicit", "name": "交互 Agent"}]
                },
                {
                    "id": "proj-other",
                    "name": "OtherProj",
                    "cwd": "/tmp/other",
                    "agents": [{"key": "proj-other:explicit", "role": "explicit", "name": "交互 Agent"}]
                }
            ]
        }]
    });
    let out = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": ws.to_string()
        }
    }));
    assert_eq!(out["ok"], true);
}

#[test]
fn select_session_reveals_project_fold_and_topbar_roles_do_not_repeat_project_name() {
    assert_eq!(dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}))["ok"], true);
    ingest_workspaces();

    let sel = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {"act": "select_session", "agent_key": "proj-ha:explicit"},
        "include_shell_html": true
    }));
    assert_eq!(sel["ok"], true);
    assert_eq!(sel["payload"]["activeProjectId"], "proj-ha");
    assert_eq!(sel["payload"]["activeSessionId"], "main");
    assert_eq!(sel["payload"]["activeCenterTab"], "session");
    assert!(sel["payload"].get("activeDrillTaskId").is_none());

    let html = sel["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        html.contains(r#"class="proj-node rail-proj-wrap selected-proj expanded""#),
        "selected project must stay expanded so the active session is visible: {html}"
    );
    assert!(
        html.contains(r#"<span class="scope-title" id="btn-tr-session-identity">humanagent</span><span class="scope-sub">· 交互 Agent</span>"#),
        "topbar should pair project name with role label only: {html}"
    );
    assert!(
        !html.contains("humanagent · humanagent") && !html.contains("· humanagent"),
        "topbar must not repeat the project display name: {html}"
    );

    // Manual collapse, then selecting a session again must re-open the active project fold.
    let collapsed = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {"act": "toggle_fold", "fold_key": "space_proj:proj-ha"},
        "include_shell_html": true
    }));
    assert!(collapsed["payload"]["shellHtml"]
        .as_str()
        .unwrap_or("")
        .contains(r#"class="proj-node rail-proj-wrap selected-proj collapsed""#));

    let reselected = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {"act": "select_chat_session", "agent_key": "proj-ha:explicit", "session_id": "main"},
        "include_shell_html": true
    }));
    assert_eq!(reselected["payload"]["activeSessionId"], "main");
    assert!(reselected["payload"]["shellHtml"]
        .as_str()
        .unwrap_or("")
        .contains(r#"class="proj-node rail-proj-wrap selected-proj expanded""#));

    // Panel navigation reports the canonical center tab for URL route sync.
    let board = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {"act": "open_panel", "panel_tab": "board"},
        "include_shell_html": true
    }));
    assert_eq!(board["payload"]["activeCenterTab"], "board");
    assert_eq!(board["payload"]["activeProjectId"], "proj-ha");
}

#[test]
fn drill_task_syncs_active_project_and_agent_scope_and_reports_route_payload() {
    assert_eq!(dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}))["ok"], true);
    ingest_workspaces();
    let ceo = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {"act": "select_session", "agent_key": "global:ceo"}
    }));
    assert_eq!(ceo["payload"]["activeProjectId"], "global");

    let tasks = json!({
        "tasks": [{
            "taskId": "t-ha-bg",
            "projectId": "proj-ha",
            "agentKey": "proj-ha:implicit",
            "currentOwner": "proj-ha:implicit",
            "title": "后台编排任务",
            "status": "running",
            "stage": "in_progress",
            "createdAt": "2026-12-26T08:00:00Z",
            "updatedAt": "2026-12-26T08:05:00Z"
        }]
    });
    let ingested = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": tasks.to_string()
        }
    }));
    assert_eq!(ingested["ok"], true);

    let drilled = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {"act": "drill_task", "task_id": "t-ha-bg"},
        "include_shell_html": true
    }));
    assert_eq!(drilled["ok"], true);
    assert_eq!(drilled["payload"]["activeDrillTaskId"], "t-ha-bg");
    assert_eq!(drilled["payload"]["activeProjectId"], "proj-ha");
    assert_eq!(drilled["payload"]["activeAgentKey"], "proj-ha:implicit");
    let html = drilled["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        html.contains(r#"<span class="scope-title" id="btn-tr-session-identity">humanagent</span>"#),
        "drilled task topbar must show the task's project rather than the previous global scope: {html}"
    );
    assert!(
        html.contains("selected-proj is-busy expanded"),
        "drilled task keeps its project folder revealed: {html}"
    );

    // Exiting the drill keeps the synced project/agent scope and clears the task route field.
    let exited = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {"act": "exit_drill"},
        "include_shell_html": true
    }));
    assert!(exited["payload"].get("activeDrillTaskId").is_none());
    assert_eq!(exited["payload"]["activeProjectId"], "proj-ha");
    assert_eq!(exited["payload"]["activeAgentKey"], "proj-ha:implicit");
}