use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

fn render_surface_html(surface: &str) -> String {
    let res = dispatch(json!({ "cmd": "render_surface", "surface": surface }));
    assert_eq!(res["ok"], true, "render_surface({surface}) failed: {res}");
    res["payload"]["html"].as_str().unwrap_or("").to_string()
}

fn boot_with_ceo_approval() {
    let boot = dispatch(json!({
        "cmd": "boot",
        "viewport_width_px": 1440,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);

    let runtime_payload = json!({
        "tasks": [
            {
                "taskId": "task-ceo-approval",
                "projectId": "global",
                "agentKey": "global:ceo",
                "title": "确认全局总控任务处置方式",
                "status": "blocked",
                "stage": "in_progress",
                "waitingQuestion": "请核验并决定是否放行，详见 `docs/plan/approval.md`",
                "pendingAsk": {
                    "question": "请核验并决定是否放行，详见 `docs/plan/approval.md`",
                    "multiSelect": false,
                    "askedBy": "global:ceo",
                    "options": [
                        { "label": "核验后批准放行" },
                        { "label": "暂缓并保留未完成状态" }
                    ]
                },
                "pendingApproval": {
                    "approvalId": "apr-ceo-1",
                    "kind": "feedback",
                    "reason": "请核验并决定是否放行，详见 `docs/plan/approval.md`",
                    "requestedBy": "global:ceo",
                    "originInitiator": "global:ceo",
                    "currentApprover": "global:ceo",
                    "escalationChain": ["global:ceo", "human"],
                    "requiresHuman": true,
                    "createdAt": "2026-12-23T12:00:00Z"
                }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": runtime_payload.to_string()
        }
    }));
}

#[test]
fn whitebox_approval_drawer_renders_full_reason_docs_options_and_actions_inline() {
    boot_with_ceo_approval();

    let opened = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "approvals" },
        "include_shell_html": true
    }));
    assert_eq!(opened["ok"], true);
    let shell = opened["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        shell.contains("待审批 · 1"),
        "pending approval badge must describe the pending decision rather than claiming it belongs to CEO: {shell}"
    );
    assert!(
        !shell.contains("CEO · 1"),
        "pending approval must not be labeled as CEO · 1 in the top bar: {shell}"
    );

    let drawer = render_surface_html("c5");
    for required in [
        "data-inline-approval-task=\"task-ceo-approval\"",
        "确认全局总控任务处置方式",
        "请核验并决定是否放行",
        "docs/plan/approval.md",
        "data-open-doc-path=\"docs/plan/approval.md\"",
        "data-task-act=\"approve\" data-tid=\"task-ceo-approval\"",
        "data-task-act=\"reject\" data-tid=\"task-ceo-approval\"",
        "data-bop=\"task:task-ceo-approval:approval_audit\"",
        "data-approval-custom-input=\"task-ceo-approval\"",
        "核验后批准放行",
    ] {
        assert!(
            drawer.contains(required),
            "approval drawer must show full decision detail and one-click actions without jump hops; missing `{required}` in: {drawer}"
        );
    }
    assert!(
        !drawer.contains("查看任务 ›"),
        "approval drawer must not duplicate items as shallow `查看任务 ›` jump rows: {drawer}"
    );
}

#[test]
fn blackbox_project_approval_stays_scoped_to_project_and_is_actionable_in_place() {
    let boot = dispatch(json!({
        "cmd": "boot",
        "viewport_width_px": 1440,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);
    let snapshot = json!({
        "workspaces": [
            { "id": "ws-alpha", "name": "核心底座", "cwd": "/Volumes/extension/code/humanagent" }
        ],
        "projects": [
            {
                "id": "proj-alpha",
                "name": "NNAnything",
                "workspaceId": "ws-alpha",
                "cwd": "/Volumes/extension/code/humanagent",
                "agents": [
                    { "key": "proj-alpha:explicit", "role": "explicit", "name": "交互 Agent" }
                ]
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": snapshot.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-alpha" }
    }));
    let runtime_payload = json!({
        "tasks": [
            {
                "taskId": "task-project-approval",
                "projectId": "proj-alpha",
                "agentKey": "proj-alpha:explicit",
                "title": "确认项目内发布方案",
                "status": "blocked",
                "stage": "in_progress",
                "waitingQuestion": "请确认是否按方案 A 执行，说明见 `docs/plan/project-release.md`",
                "pendingAsk": {
                    "question": "请确认是否按方案 A 执行，说明见 `docs/plan/project-release.md`",
                    "multiSelect": false,
                    "askedBy": "proj-alpha:explicit",
                    "options": [
                        { "label": "按方案 A 执行" },
                        { "label": "先补充影响评估" }
                    ]
                },
                "pendingApproval": {
                    "approvalId": "apr-proj-1",
                    "kind": "feedback",
                    "reason": "请确认是否按方案 A 执行，说明见 `docs/plan/project-release.md`",
                    "requestedBy": "proj-alpha:explicit",
                    "originInitiator": "proj-alpha:explicit",
                    "currentApprover": "human",
                    "escalationChain": ["proj-alpha:explicit", "human"],
                    "requiresHuman": true,
                    "createdAt": "2026-12-23T12:05:00Z"
                }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": runtime_payload.to_string()
        }
    }));

    let opened = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "approvals" },
        "include_shell_html": true
    }));
    assert_eq!(opened["ok"], true);
    let shell = opened["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        shell.contains("待审批 · 1") && !shell.contains("CEO · 1"),
        "project approval must stay on the project pending label and not move under CEO: {shell}"
    );

    let drawer = render_surface_html("c5");
    for required in [
        "data-inline-approval-task=\"task-project-approval\"",
        "请确认是否按方案 A 执行",
        "data-open-doc-path=\"docs/plan/project-release.md\"",
        "按方案 A 执行",
        "data-task-act=\"approve\" data-tid=\"task-project-approval\"",
        "data-approval-custom-input=\"task-project-approval\"",
    ] {
        assert!(
            drawer.contains(required),
            "project approval drawer must expose full content and one-click decision controls; missing `{required}` in: {drawer}"
        );
    }
}
#[test]
fn whitebox_approval_inbox_lists_other_scopes_when_active_project_has_zero_pending() {
    let boot = dispatch(json!({
        "cmd": "boot",
        "viewport_width_px": 1440,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);
    let snapshot = json!({
        "workspaces": [
            {
                "id": "ws-alpha",
                "name": "核心底座",
                "cwd": "/Volumes/extension/code/humanagent",
                "projects": [
                    {
                        "id": "proj-alpha",
                        "name": "NovelMobile",
                        "cwd": "/Volumes/extension/code/novelmobile",
                        "agents": [
                            { "key": "proj-alpha:explicit", "role": "explicit", "name": "交互 Agent" }
                        ]
                    }
                ]
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": snapshot.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-alpha" }
    }));
    let runtime_payload = json!({
        "tasks": [
            {
                "taskId": "task-ceo-approval",
                "projectId": "global",
                "agentKey": "global:ceo",
                "title": "确认全局总控任务处置方式",
                "status": "blocked",
                "stage": "in_progress",
                "waitingQuestion": "请核验并决定是否放行",
                "pendingAsk": {
                    "question": "请核验并决定是否放行",
                    "multiSelect": false,
                    "askedBy": "global:ceo",
                    "options": [
                        { "label": "核验后批准放行" }
                    ]
                },
                "pendingApproval": {
                    "approvalId": "apr-ceo-1",
                    "kind": "feedback",
                    "reason": "请核验并决定是否放行",
                    "requestedBy": "global:ceo",
                    "originInitiator": "global:ceo",
                    "currentApprover": "global:ceo",
                    "escalationChain": ["global:ceo", "human"],
                    "requiresHuman": true,
                    "createdAt": "2026-12-23T12:00:00Z"
                }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": runtime_payload.to_string()
        }
    }));

    let opened = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "approvals" },
        "include_shell_html": true
    }));
    assert_eq!(opened["ok"], true);
    let shell = opened["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        shell.contains("待审批 · 1"),
        "top bar pending count must match the visible approval inbox item: {shell}"
    );
    let drawer = render_surface_html("c5");
    assert!(
        drawer.contains("data-inline-approval-task=\"task-ceo-approval\"")
            && drawer.contains("请核验并决定是否放行")
            && drawer.contains("data-task-act=\"approve\" data-tid=\"task-ceo-approval\""),
        "approval inbox opened from a project with 0 local approvals must still show pending approvals from other scopes: {drawer}"
    );
    assert!(
        !drawer.contains("0 待审 · 全绿"),
        "global approval inbox must not show an empty zero state while the top bar says 1 pending: {drawer}"
    );
}

#[test]
fn blackbox_global_approval_inbox_shows_cross_project_cards_with_scope_label() {
    let boot = dispatch(json!({
        "cmd": "boot",
        "viewport_width_px": 1440,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);
    let snapshot = json!({
        "workspaces": [
            {
                "id": "ws-alpha",
                "name": "核心底座",
                "cwd": "/Volumes/extension/code/humanagent",
                "projects": [
                    {
                        "id": "proj-alpha",
                        "name": "Alpha",
                        "cwd": "/Volumes/extension/code/alpha",
                        "agents": [
                            { "key": "proj-alpha:explicit", "role": "explicit", "name": "交互 Agent" }
                        ]
                    },
                    {
                        "id": "proj-beta",
                        "name": "Beta",
                        "cwd": "/Volumes/extension/code/beta",
                        "agents": [
                            { "key": "proj-beta:explicit", "role": "explicit", "name": "交互 Agent" }
                        ]
                    }
                ]
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": snapshot.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-alpha" }
    }));
    let runtime_payload = json!({
        "tasks": [
            {
                "taskId": "task-beta-approval",
                "projectId": "proj-beta",
                "agentKey": "proj-beta:explicit",
                "title": "Beta 项目确认发布方案",
                "status": "blocked",
                "stage": "in_progress",
                "waitingQuestion": "请确认 Beta 是否执行发布",
                "pendingAsk": {
                    "question": "请确认 Beta 是否执行发布",
                    "multiSelect": false,
                    "askedBy": "proj-beta:explicit",
                    "options": [
                        { "label": "批准 Beta 发布" }
                    ]
                },
                "pendingApproval": {
                    "approvalId": "apr-beta-1",
                    "kind": "feedback",
                    "reason": "请确认 Beta 是否执行发布",
                    "requestedBy": "proj-beta:explicit",
                    "originInitiator": "proj-beta:explicit",
                    "currentApprover": "human",
                    "escalationChain": ["proj-beta:explicit", "human"],
                    "requiresHuman": true,
                    "createdAt": "2026-12-23T12:10:00Z"
                }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": runtime_payload.to_string()
        }
    }));

    let opened = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "approvals" },
        "include_shell_html": true
    }));
    assert_eq!(opened["ok"], true);
    let shell = opened["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        shell.contains("待审批 · 1"),
        "top bar badge must reflect the cross-project pending approval count: {shell}"
    );
    let drawer = render_surface_html("c5");
    for required in [
        "data-inline-approval-task=\"task-beta-approval\"",
        "Beta 项目确认发布方案",
        "请确认 Beta 是否执行发布",
        "Beta",
        "批准 Beta 发布",
        "data-task-act=\"approve\" data-tid=\"task-beta-approval\"",
    ] {
        assert!(
            drawer.contains(required),
            "cross-project approval inbox must render the beta approval card with its project scope; missing `{required}` in: {drawer}"
        );
    }
}
