use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

fn sidebar_html_with_running_roles() -> String {
    let boot = dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}));
    assert_eq!(boot["ok"], true);

    let ws = json!({
        "globalProjects": [{"id": "global", "name": "全局总控", "agents": [{"key": "global:ceo", "role": "ceo", "name": "CEO"}]}],
        "workspaces": [{
            "id": "ws-route",
            "name": "routecodex",
            "cwd": "/root/routecodex",
            "projects": [{
                "id": "proj-route",
                "name": "routecodex 项目",
                "cwd": "/root/routecodex",
                "agents": [
                    {"key": "proj-route:explicit", "role": "explicit", "name": "交互 Agent"},
                    {"key": "proj-route:implicit", "role": "implicit", "name": "后台编排"}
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

    let tasks = json!({
        "tasks": [
            {
                "taskId": "task-orch-peek",
                "projectId": "proj-route",
                "agentKey": "proj-route:implicit",
                "currentOwner": "proj-route:implicit",
                "title": "独立只读复核：V3 构建审计",
                "status": "running",
                "stage": "in_progress",
                "progressNote": "独立只读复核：V3 构建审计",
                "createdAt": "2026-12-24T08:00:00Z",
                "updatedAt": "2026-12-24T08:05:00Z"
            },
            {
                "taskId": "task-orch-parent",
                "projectId": "proj-route",
                "agentKey": "proj-route:implicit",
                "title": "后台编排主任务",
                "status": "running",
                "stage": "in_progress",
                "createdAt": "2026-12-24T07:00:00Z",
                "updatedAt": "2026-12-24T08:04:00Z"
            },
            {
                "taskId": "task-worker-child",
                "parentTaskId": "task-orch-parent",
                "projectId": "proj-route",
                "agentKey": "proj-route:implicit",
                "subagentRole": "worker",
                "title": "Worker 子任务执行",
                "status": "running",
                "stage": "in_progress",
                "createdAt": "2026-12-24T07:30:00Z",
                "updatedAt": "2026-12-24T08:03:00Z"
            }
        ]
    });
    let out = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": tasks.to_string()
        },
        "include_shell_html": true
    }));
    out["payload"]["shellHtml"].as_str().unwrap_or("").to_string()
}

#[test]
fn sidebar_role_taxonomy_uses_canonical_interaction_orchestrator_worker_labels() {
    let html = sidebar_html_with_running_roles();
    assert!(!html.contains("ws-peek-name\">implicit<"), "sidebar peeks must not leak raw `implicit` role key: {html}");
    assert!(html.contains("ws-peek-name\">后台编排<"), "sidebar running peek should present canonical `后台编排` role label: {html}");
    assert!(
        html.contains(r#"<span class="role-label-text">交互</span>"#)
            && html.contains(r#"<span class="role-label-text">后台编排</span>"#),
        "role tree headers must use canonical `交互` / `后台编排` labels: {html}"
    );
    assert!(
        html.contains("role-kind-interactive") && html.contains("role-kind-orchestrator"),
        "role tree branches must carry table-driven taxonomy classes: {html}"
    );
    assert!(html.contains("role-task-tree"), "role task trees must carry role-task-tree class: {html}");
    let explicit_row = html
        .split(r#"data-select-session="proj-route:explicit">"#)
        .nth(1)
        .and_then(|rest| rest.split("</button>").next())
        .unwrap_or("");
    assert!(
        explicit_row.contains(r#"class="role-ic""#)
            && explicit_row.contains(r#"data-icon="agent_explicit""#)
            && explicit_row.contains(r#"<span class="dot idle" aria-hidden="true"></span><span class="role-label-text">交互</span></span>"#)
            && !explicit_row.contains("空闲"),
        "idle role header must render its Codex role icon and stay quiet without an `空闲` badge: {explicit_row}"
    );
    assert!(!html.contains(">空闲<"), "sidebar must not emit redundant `空闲` badges: {html}");
    assert!(!html.contains(">交互 Agent<"), "sidebar role headers must not mix `交互 Agent` with `交互` taxonomy: {html}");
    assert!(html.contains(">Worker<"), "worker subtask should keep the canonical `Worker` role tag: {html}");
}

#[test]
fn role_display_table_is_exhaustive() {
    use ha_types::task_projection_core::{
        resolve_role_sidebar_label, resolve_role_taxonomy_css_class, AGENT_ROLE_DISPLAY_TABLE,
    };

    assert_eq!(AGENT_ROLE_DISPLAY_TABLE.len(), 8);
    for row in AGENT_ROLE_DISPLAY_TABLE {
        assert_eq!(resolve_role_sidebar_label(row.role_key), row.sidebar_label);
        assert_eq!(
            resolve_role_taxonomy_css_class(row.role_key),
            row.taxonomy_css_class
        );
        let scoped = format!("proj-1:{}", row.role_key);
        assert_eq!(resolve_role_sidebar_label(&scoped), row.sidebar_label);
        assert_eq!(
            resolve_role_taxonomy_css_class(&scoped),
            row.taxonomy_css_class
        );
    }
    assert_eq!(resolve_role_sidebar_label("unknown"), "协作成员");
    assert_eq!(resolve_role_taxonomy_css_class("unknown"), "role-kind-worker");
}
