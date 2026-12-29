use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

const TRANSIENT_ERR: &str = "error sending request for url (http://127.0.0.1:4444/v1/responses)";

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

fn render_with_journal(status: &str, journal: Value) -> String {
    let boot = dispatch(json!({"cmd": "boot", "viewport_width_px": 1440, "live_sync": true}));
    assert_eq!(boot["ok"], true);

    let ws = json!({
        "globalProjects": [{"id": "global", "name": "全局总控", "agents": [{"key": "global:ceo", "role": "ceo", "name": "CEO"}]}],
        "workspaces": [{
            "id": "ws-fi",
            "name": "FIClash",
            "cwd": "/srv/FIClash",
            "projects": [{
                "id": "proj-fi",
                "name": "FIClash",
                "cwd": "/srv/FIClash",
                "agents": [
                    {"key": "proj-fi:explicit", "role": "explicit", "name": "交互"},
                    {"key": "proj-fi:implicit", "role": "implicit", "name": "后台编排"}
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
        "action": { "act": "select_project", "project_id": "proj-fi" }
    }));
    let tasks = json!({
        "tasks": [{
            "taskId": "task-c0693522",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:implicit",
            "currentOwner": "proj-fi:implicit",
            "title": "降级鸿蒙Flutter至3.44.9并构建HAP",
            "status": status,
            "stage": status,
            "createdAt": "2026-12-24T12:00:00Z",
            "updatedAt": "2026-12-24T12:39:25Z"
        }]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": tasks.to_string()
        }
    }));
    let detail = json!({
        "task": {
            "taskId": "task-c0693522",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:implicit",
            "currentOwner": "proj-fi:implicit",
            "title": "降级鸿蒙Flutter至3.44.9并构建HAP",
            "status": status,
            "stage": status,
            "createdAt": "2026-12-24T12:00:00Z",
            "updatedAt": "2026-12-24T12:39:25Z"
        },
        "journal": journal
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:task-c0693522",
            "status_code": 200,
            "content_type": "application/json",
            "body": detail.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "task_dock:task-c0693522" },
        "include_shell_html": true
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_stream:task-c0693522" },
        "include_shell_html": true
    }))["payload"]["shellHtml"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[test]
fn active_transient_retry_renders_red_error_headline_and_icon() {
    let journal = json!([
        {
            "kind": "tool.call",
            "ts": "2026-12-24T12:28:10Z",
            "data": { "name": "shell_exec", "arguments": { "command": "flutter build hap" } }
        },
        {
            "kind": "tool.result",
            "ts": "2026-12-24T12:28:11Z",
            "data": { "ok": true, "output": "ok" }
        },
        {
            "kind": "task.retry",
            "ts": "2026-12-24T12:28:13Z",
            "data": { "attempt": 1, "delayMs": 1700, "error": TRANSIENT_ERR }
        }
    ]);
    let html = render_with_journal("running", journal);
    assert!(
        html.contains(r#"class="v2-live-stream-head is-error""#),
        "active transient retry must mark live-stream head as is-error: {html}"
    );
    assert!(
        html.contains(r#"class="v2-live-stream-title is-error""#),
        "active transient retry must mark live-stream title as is-error: {html}"
    );
    assert!(
        html.contains(TRANSIENT_ERR),
        "active transient retry must display transient error text while retrying: {html}"
    );
    assert!(
        html.contains(r#"<path d="M8 5v3.5"/><circle cx="8" cy="11" r=".5" fill="currentColor"/>"#),
        "active transient retry must render error SVG icon instead of spinner/check: {html}"
    );
}

#[test]
fn recovered_task_clears_transient_retry_error_from_live_stream() {
    let journal = json!([
        {
            "kind": "task.retry",
            "ts": "2026-12-24T12:28:13Z",
            "data": { "attempt": 1, "delayMs": 1700, "error": TRANSIENT_ERR }
        },
        {
            "kind": "model.reasoning",
            "ts": "2026-12-24T12:38:36Z",
            "data": { "text": "继续核实构建产物与签名状态" }
        },
        {
            "kind": "tool.call",
            "ts": "2026-12-24T12:39:25Z",
            "data": { "name": "shell_exec", "arguments": { "command": "ls -la build/ohos" } }
        },
        {
            "kind": "tool.result",
            "ts": "2026-12-24T12:39:25Z",
            "data": { "ok": true, "output": "app-signed.hap" }
        },
        {
            "kind": "checkpoint",
            "ts": "2026-12-24T12:39:25Z",
            "data": { "summary": "阶段2完成并提交" }
        },
        {
            "kind": "task.handoff",
            "ts": "2026-12-24T12:39:25Z",
            "data": { "outcome": "ready_for_review" }
        }
    ]);
    let html = render_with_journal("ready_for_review", journal);
    assert!(
        !html.contains(TRANSIENT_ERR),
        "recovered task must clear transient retry error from live stream headline and steps: {html}"
    );
    assert!(
        !html.contains("v2-live-stream-head is-error"),
        "recovered task must not retain is-error head class: {html}"
    );
    assert!(
        !html.contains("v2-live-stream-title is-error"),
        "recovered task must not retain is-error title class: {html}"
    );
    assert!(
        html.contains("继续核实构建产物与签名状态") || html.contains("ls -la build/ohos"),
        "recovered task must display healthy progress headline: {html}"
    );
}

#[test]
fn running_task_clears_stale_transient_error_after_live_sse_healthy_progress() {
    let journal = json!([
        {
            "kind": "task.retry",
            "ts": "2026-12-28T07:02:20Z",
            "data": { "attempt": 1, "delayMs": 4520, "error": "model produced no valid response within 90000ms" }
        },
        {
            "kind": "model.reasoning",
            "ts": "2026-12-28T07:12:13Z",
            "data": { "text": "继续检查 nn browser 参数" }
        },
        {
            "kind": "tool.result",
            "ts": "2026-12-28T07:12:42Z",
            "data": { "ok": true, "output": "satisfied" }
        }
    ]);
    let _ = render_with_journal("running", journal);

    // Inject a live anomaly event (e.g. task.stalled), then a healthy SSE progress event.
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "task.stalled",
            "data_json": json!({
                "taskId": "task-c0693522",
                "message": "任务长时间无进展（超过 300 秒）"
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "model.reasoning",
            "data_json": json!({
                "taskId": "task-c0693522",
                "text": "恢复推理中"
            }).to_string()
        }
    }));

    let html = dispatch(json!({
        "cmd": "render_surface",
        "surface": "c3"
    }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();

    assert!(
        !html.contains("任务长时间无进展（超过 300 秒）"),
        "healthy model.reasoning SSE event must clear task.stalled anomaly banner: {html}"
    );
    assert!(
        !html.contains("model produced no valid response within 90000ms"),
        "running task with newer healthy steps must not show stale retry error: {html}"
    );
}

#[test]
fn retry_resumed_event_clears_transient_error_in_journal_and_live_sse() {
    let journal = json!([
        {
            "kind": "task.retry",
            "ts": "2026-12-28T18:19:05Z",
            "data": { "attempt": 1, "delayMs": 2000, "error": TRANSIENT_ERR }
        },
        {
            "kind": "task.retry_resumed",
            "ts": "2026-12-28T18:19:07Z",
            "data": { "providerId": "rcc-10000", "model": "omlx-deepseek", "reason": "重试退避结束，继续模型推理" }
        }
    ]);
    let html_after_journal = render_with_journal("running", journal);
    assert!(
        !html_after_journal.contains(TRANSIENT_ERR),
        "task.retry_resumed in journal must clear transient error text: {html_after_journal}"
    );
    assert!(
        !html_after_journal.contains("v2-live-stream-head is-error"),
        "task.retry_resumed in journal must clear is-error head class: {html_after_journal}"
    );

    // Also verify live SSE task.stalled anomaly + task.retry_resumed clears anomaly banner immediately.
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "task.stalled",
            "data_json": json!({
                "taskId": "task-c0693522",
                "message": "任务已持续 300 秒无事件（仅观测提醒，框架不强杀）"
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "task.retry_resumed",
            "data_json": json!({
                "taskId": "task-c0693522",
                "providerId": "rcc-10000",
                "model": "omlx-deepseek"
            }).to_string()
        }
    }));
    let html_after_sse = dispatch(json!({
        "cmd": "render_surface",
        "surface": "c3"
    }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        !html_after_sse.contains("任务已持续 300 秒无事件"),
        "live SSE task.retry_resumed must clear task.stalled anomaly banner: {html_after_sse}"
    );
}
