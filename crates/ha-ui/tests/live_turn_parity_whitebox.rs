use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse json")
}

fn render_surface(surface: &str) -> String {
    let res = call(json!({
        "cmd": "render_surface",
        "surface": surface
    }));
    assert_eq!(res["ok"], true, "render_surface({surface}) must succeed");
    res["payload"]["html"]
        .as_str()
        .expect("surface html")
        .to_string()
}

#[test]
fn v2_live_turn_zone_persists_after_submit_and_renders_telemetry_journal_and_steps() {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": 392,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);

    // 1. Submit prompt -> bottom Live Run Zone renders immediately even before chat ack.
    let sub = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "submit_prompt",
            "text": "请并发验证三个搜索引擎"
        }
    }));
    assert_eq!(sub["ok"], true);
    let html_after_submit = render_surface("c3");
    assert!(html_after_submit.contains("v2-live-zone"));
    assert!(html_after_submit.contains("正在解析并路由"));
    assert!(html_after_submit.contains("v2-live-breathe-dot"));
    let turn_pos = html_after_submit.find("stream-turn-block").expect("user turn block");
    let live_pos = html_after_submit.find("v2-live-zone").expect("bottom live zone");
    assert!(live_pos > turn_pos, "Live Run Zone must sit BELOW the latest message turn");

    // 2. Refresh chat history with bare user message (no assistant reply yet) -> live zone stays visible.
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:global:ceo",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "messages": [
                    { "seq": 10, "data": { "role": "user", "content": "请并发验证三个搜索引擎" } }
                ]
            }).to_string()
        }
    }));
    let html_bare_chat = render_surface("c3");
    assert!(
        html_bare_chat.contains("v2-live-zone") && html_bare_chat.contains("正在解析并路由"),
        "Bottom Live Run Zone must not vanish when chat.history refreshes with only the user message"
    );

    // 3. Ingest state_snapshot with activeIntake + running task telemetry.
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasksVersion": 101,
                "activeIntakes": [
                    {
                        "requestId": "req-99",
                        "agentKey": "global:ceo",
                        "stage": "retrying",
                        "attempt": 2,
                        "previewText": "请并发验证三个搜索引擎",
                        "startedAt": "2026-12-20T08:30:00Z"
                    }
                ],
                "activeTasks": [
                    {
                        "taskId": "task-live-1",
                        "title": "并发测试三引擎",
                        "status": "running",
                        "agentKey": "global:ceo",
                        "semanticStage": "执行工具等待结果",
                        "progressNote": "正在并发请求远端 VPS 节点",
                        "createdAt": "2026-12-20T08:30:05Z",
                        "lastExecutionAt": "2026-12-20T08:31:10Z",
                        "liveStats": {
                            "model": "gpt-5.4",
                            "providerId": "rcc",
                            "modelCalls": 3,
                            "toolCalls": 5,
                            "inputTokens": 10000,
                            "outputTokens": 2000,
                            "cachedInputTokens": 8500,
                            "totalTokens": 12000
                        }
                    }
                ]
            }).to_string()
        }
    }));

    // 4. Ingest live journal response -> headline, prose, expandable step details appear in bottom zone.
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "live_journal:task-live-1",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "task": {
                    "taskId": "task-live-1",
                    "title": "并发测试三引擎",
                    "status": "running",
                    "agentKey": "global:ceo"
                },
                "journal": [
                    { "kind": "model.reasoning", "ts": "2026-12-20T08:31:00Z", "data": { "text": "先检查三个 VPS 节点延迟" } },
                    { "kind": "tool.call", "ts": "2026-12-20T08:31:05Z", "data": { "name": "zterm.exec", "command": "curl -s https://example.com" } },
                    { "kind": "model.text", "ts": "2026-12-20T08:31:09Z", "data": { "text": "节点 1 已返回结果，继续聚合。" } }
                ]
            }).to_string()
        }
    }));

    let live_html = render_surface("c3");
    assert!(live_html.contains("正在重试路由"));
    assert!(live_html.contains("第 2 次尝试"));
    assert!(live_html.contains("v2-task-mini-card"));
    assert!(live_html.contains(r#"data-drill-task="task-live-1""#));
    assert!(live_html.contains("v2-task-ticker"));
    assert!(live_html.contains("zterm.exec · curl -s https://example.com"));
    assert!(!live_html.to_ascii_lowercase().contains("#3b82f6"));

    // Clicking the compact card drills into full live telemetry, prose, and steps.
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "drill_task",
            "task_id": "task-live-1"
        }
    }));
    let drill_html = render_surface("c3");
    assert!(drill_html.contains("data-live-started-at=\"2026-12-20T08:30:05Z\""));
    assert!(drill_html.contains("data-live-activity-at=\"2026-12-20T08:31:10Z\""));
    assert!(drill_html.contains("共 8 步"));
    assert!(drill_html.contains("调用 3 次"));
    assert!(drill_html.contains("12.0K tok"));
    assert!(drill_html.contains("缓存 85%"));
    assert!(drill_html.contains("gpt-5.4"));
    assert!(drill_html.contains("zterm.exec · curl -s https://example.com"));
    assert!(drill_html.contains("节点 1 已返回结果，继续聚合。"));
    assert!(!drill_html.to_ascii_lowercase().contains("#3b82f6"));
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "exit_drill" }
    }));

    // 5. SSE tool.started triggers live_journal:{tid} refresh; intake.updated completed clears intake inline.
    let tool_sse = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 200,
            "data_json": json!({
                "kind": "tool.started",
                "taskId": "task-live-1"
            }).to_string()
        }
    }));
    let ef_tags: Vec<&str> = tool_sse["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["tag"].as_str())
        .collect();
    assert!(
        ef_tags.contains(&"live_journal:task-live-1"),
        "tool.started must queue live_journal:task-live-1, got {ef_tags:?}"
    );

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 201,
            "data_json": json!({
                "kind": "intake.updated",
                "requestId": "req-99",
                "stage": "completed",
                "agentKey": "global:ceo"
            }).to_string()
        }
    }));
    let after_done = render_surface("c3");
    assert!(!after_done.contains("正在重试路由"));
}
