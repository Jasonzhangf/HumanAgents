//! Blackbox UI test exercising the real WASM ABI (`dispatch_ui_command_json`) for live
//! `planSteps` hydration, default-expanded Execution Plan card rendering on `c3`, toggle fold/unfold,
//! and incremental SSE `task.updated` plan updates.
//! Linked to `BUG-proj-787818a8-0191`.

use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call_abi(payload: Value) -> Value {
    let raw = dispatch_ui_command_json(&payload.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

#[test]
fn live_plan_card_hydrates_renders_expanded_by_default_toggles_and_updates_via_sse() {
    let boot = call_abi(json!({
        "cmd": "boot",
        "viewport_width": 1280,
        "form_factor": "desktop",
        "live_sync": true,
        "bootstrap": {
            "platform": "desktop",
            "hostMode": "remote",
            "endpoint": "http://127.0.0.1:10086"
        }
    }));
    assert_eq!(boot["ok"], true, "boot failed: {boot}");

    let tasks_body = json!({
        "tasks": [
            {
                "taskId": "task-plan-1",
                "title": "Build live plan card",
                "status": "running",
                "stage": "executing",
                "projectId": "proj-plan",
                "agentKey": "proj-plan:explicit",
                "sessionId": "main",
                "ownerEpoch": 2,
                "turnCount": 1,
                "createdAt": "2026-12-27T07:50:00Z",
                "updatedAt": "2026-12-27T07:50:05Z",
                "planSteps": [
                    { "id": "step-1", "title": "Inspect logs", "status": "done" },
                    { "id": "step-2", "title": "Implement plan card", "status": "in_progress" },
                    { "id": "step-3", "title": "Verify tests", "status": "pending" }
                ]
            }
        ]
    });
    let proj_body = json!({
        "workspaces": [
            {
                "id": "ws-plan",
                "name": "plan-repo",
                "cwd": "/tmp/plan-repo",
                "projects": [
                    { "id": "proj-plan", "name": "plan-repo", "cwd": "/tmp/plan-repo" }
                ]
            }
        ]
    });

    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "ingest_http_response",
                "tag": "workspaces",
                "status_code": 200,
                "content_type": "application/json",
                "body": proj_body.to_string()
            }
        }))["ok"],
        true
    );
    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "ingest_http_response",
                "tag": "tasks",
                "status_code": 200,
                "content_type": "application/json",
                "body": tasks_body.to_string()
            }
        }))["ok"],
        true
    );
    assert_eq!(
        call_abi(json!({
            "cmd": "dispatch_action",
            "action": {
                "act": "select_project",
                "project_id": "proj-plan"
            }
        }))["ok"],
        true
    );

    let c3_open = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }));
    let html_open = c3_open["payload"]["html"].as_str().unwrap_or("");
    assert!(
        html_open.contains(r#"data-live-plan-task="task-plan-1""#),
        "main live stream must render execution plan card: {html_open}"
    );
    assert!(
        html_open.contains(r#"data-toggle-fold="live_plan:task-plan-1" aria-expanded="true""#),
        "execution plan card must be expanded by default: {html_open}"
    );
    assert!(html_open.contains(r#"<ol class="v2-live-plan-list""#), "{html_open}");
    assert!(html_open.contains("1/3"), "progress must read 1/3: {html_open}");
    let plan_start = html_open.find(r#"data-live-plan-task="task-plan-1""#).unwrap();
    let plan_end = html_open[plan_start..].find("</section>").unwrap() + plan_start;
    let plan_card_html = &html_open[plan_start..plan_end];
    assert!(
        !plan_card_html.contains(r#"class="dot "#),
        "plan card must not render circular dots: {plan_card_html}"
    );
    assert!(
        !plan_card_html.contains("v2-fold-pill"),
        "plan card must use rectangular v2-live-plan-toggle instead of v2-fold-pill: {plan_card_html}"
    );
    for expected in [
        r#"class="v2-live-plan-kicker">PLAN</span>"#,
        r#"class="v2-live-plan-toggle is-open""#,
        r#"class="v2-live-plan-bar-fill""#,
        r#"v2-live-plan-check is-done"#,
        r#"v2-live-plan-check is-active"#,
        r#"v2-live-plan-check is-pending"#,
        r#"class="v2-live-plan-idx tabular">01</span>"#,
        r#"class="v2-live-plan-idx tabular">02</span>"#,
        r#"class="v2-live-plan-idx tabular">03</span>"#,
        "Inspect logs",
        "Implement plan card",
        "Verify tests",
        "已完成",
        "进行中",
        "待办",
    ] {
        assert!(plan_card_html.contains(expected), "missing `{expected}` in {plan_card_html}");
    }

    // Collapse via ToggleFold.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_plan:task-plan-1" }
    }));
    let html_closed = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        html_closed.contains(r#"data-toggle-fold="live_plan:task-plan-1" aria-expanded="false""#),
        "plan card must collapse on first toggle: {html_closed}"
    );
    assert!(
        !html_closed.contains(r#"<ol class="v2-live-plan-list""#),
        "collapsed plan card must hide step list: {html_closed}"
    );

    // Re-expand via ToggleFold.
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_plan:task-plan-1" }
    }));
    let html_reopen = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        html_reopen.contains(r#"data-toggle-fold="live_plan:task-plan-1" aria-expanded="true""#),
        "plan card must re-expand on second toggle: {html_reopen}"
    );

    // SSE incremental plan update (no detail refetch needed).
    let sse_payload = json!({
        "seq": 1001,
        "kind": "task.updated",
        "data": {
            "taskId": "task-plan-1",
            "planUpdated": true,
            "planSteps": [
                { "id": "step-1", "title": "Inspect logs", "status": "done" },
                { "id": "step-2", "title": "Implement plan card", "status": "done" },
                { "id": "step-3", "title": "Verify tests", "status": "in_progress" }
            ]
        }
    });
    call_abi(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 1001,
            "data_json": sse_payload.to_string()
        }
    }));
    let html_updated = call_abi(json!({ "cmd": "render_surface", "surface": "c3" }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        html_updated.contains("2/3"),
        "SSE task.updated must advance plan card progress to 2/3: {html_updated}"
    );
}
