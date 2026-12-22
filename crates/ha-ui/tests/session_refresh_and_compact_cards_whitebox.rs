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

fn effect_tags(res: &Value) -> Vec<&str> {
    res["payload"]["httpEffects"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|e| e["tag"].as_str()).collect())
        .unwrap_or_default()
}

#[test]
fn session_refresh_preserves_optimistic_turn_and_queues_chat_on_intake_and_task_sse() {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": 392,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);

    // 1. Hydrate an existing completed turn (seq 10).
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:global:ceo",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "messages": [
                    { "seq": 9, "data": { "role": "user", "content": "上一条已完成问题" } },
                    { "seq": 10, "data": { "role": "assistant", "content": "上一条已回复结论" } }
                ]
            }).to_string()
        }
    }));

    // 2. User submits a new prompt.
    let sub = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "submit_prompt",
            "text": "验证即时刷新"
        }
    }));
    assert_eq!(sub["ok"], true);
    let c3_after_submit = render_surface("c3");
    assert!(
        c3_after_submit.contains("验证即时刷新"),
        "Optimistic user turn must render immediately after submit"
    );

    // 3. Stale chat:global:ceo GET arrives before POST /api/chat persists seq 11.
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:global:ceo",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "messages": [
                    { "seq": 9, "data": { "role": "user", "content": "上一条已完成问题" } },
                    { "seq": 10, "data": { "role": "assistant", "content": "上一条已回复结论" } }
                ]
            }).to_string()
        }
    }));
    let c3_after_stale = render_surface("c3");
    assert!(
        c3_after_stale.contains("验证即时刷新"),
        "Stale chat history GET must NOT wipe out optimistic pending submission"
    );
    assert!(
        c3_after_stale.contains("正在解析并路由"),
        "Pending submission intake indicator must stay visible until matched turn arrives"
    );

    // 4. intake.updated dispatching triggers immediate chat:global:ceo fetch.
    let intake_sse = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 500,
            "data_json": json!({
                "kind": "intake.updated",
                "requestId": "req-refresh-1",
                "stage": "dispatching",
                "agentKey": "global:ceo"
            }).to_string()
        }
    }));
    let intake_tags = effect_tags(&intake_sse);
    assert!(
        intake_tags.contains(&"chat:global:ceo"),
        "intake.updated dispatching must queue chat:global:ceo, got {intake_tags:?}"
    );

    // 5. Bare task.updated (without inline task object) still refreshes chat while pending submission is active.
    let task_sse = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 501,
            "data_json": json!({
                "kind": "task.updated",
                "taskId": "t-new"
            }).to_string()
        }
    }));
    let task_tags = effect_tags(&task_sse);
    assert!(
        task_tags.contains(&"chat:global:ceo"),
        "task.updated without inline task must queue chat:global:ceo while submission is pending, got {task_tags:?}"
    );

    // 6. Bare task.created / task.started always queue chat refresh for active session.
    let created_sse = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 502,
            "data_json": json!({
                "kind": "task.created",
                "taskId": "t-created"
            }).to_string()
        }
    }));
    let created_tags = effect_tags(&created_sse);
    assert!(
        created_tags.contains(&"chat:global:ceo"),
        "task.created must queue chat:global:ceo, got {created_tags:?}"
    );
}

#[test]
fn session_bottom_zone_renders_two_compact_cartoon_cards_with_scrolling_ticker_and_drill() {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": 392,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "globalProjects": [
                    { "id": "global", "name": "全局总控", "agents": [{ "key": "global:ceo", "role": "ceo", "name": "CEO" }] }
                ],
                "workspaces": [
                    {
                        "id": "ws-rn",
                        "name": "router-network",
                        "machineId": "local",
                        "cwd": "/srv/router-network",
                        "projects": [
                            {
                                "id": "proj-rn",
                                "name": "router-network",
                                "cwd": "/srv/router-network",
                                "agents": [
                                    { "key": "proj-rn:explicit", "role": "explicit", "name": "交互 Agent" },
                                    { "key": "proj-rn:implicit", "role": "implicit", "name": "隐式编排" }
                                ]
                            }
                        ]
                    }
                ]
            }).to_string()
        }
    }));

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasksVersion": 88,
                "tasks": [
                    {
                        "taskId": "rn-lead-1",
                        "title": "修复路由器掉线",
                        "status": "running",
                        "runtimeStatus": "working",
                        "projectId": "proj-rn",
                        "agentKey": "proj-rn:implicit",
                        "progressNote": "正在汇总香港与深圳节点探针结果",
                        "liveStats": {
                            "model": "gpt-5.4",
                            "modelCalls": 2,
                            "toolCalls": 3,
                            "totalTokens": 9200,
                            "inputTokens": 8000,
                            "cachedInputTokens": 6000
                        }
                    },
                    {
                        "taskId": "rn-worker-1",
                        "parentTaskId": "rn-lead-1",
                        "subagentRole": "worker",
                        "title": "验证端口映射",
                        "status": "running",
                        "runtimeStatus": "working",
                        "projectId": "proj-rn",
                        "agentKey": "proj-rn:implicit",
                        "progressNote": "执行远端健康检查命令并解析返回值"
                    },
                    {
                        "taskId": "rn-rev-1",
                        "parentTaskId": "rn-lead-1",
                        "subagentRole": "reviewer",
                        "title": "等待审查签发",
                        "status": "queued",
                        "projectId": "proj-rn",
                        "agentKey": "proj-rn:implicit"
                    }
                ]
            }).to_string()
        }
    }));

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "select_project",
            "project_id": "proj-rn"
        }
    }));

    let c3 = render_surface("c3");
    assert!(c3.contains("v2-task-mini-grid"), "Bottom zone must render v2-task-mini-grid");
    assert_eq!(
        c3.matches("v2-task-mini-card").count(),
        2,
        "Bottom zone must cap inline task cards at exactly 2 cards"
    );
    assert!(c3.contains(r#"data-drill-task="rn-lead-1""#), "Must include clickable Lead card");
    assert!(c3.contains(r#"data-drill-task="rn-worker-1""#), "Must include clickable Worker card");
    assert!(c3.contains(r#"data-role-icon="agent_lead""#), "Lead card must render built-in cartoon lead icon");
    assert!(c3.contains(r#"data-role-icon="agent_worker""#), "Worker card must render built-in cartoon worker icon");
    assert!(c3.contains("v2-task-ticker") && c3.contains("v2-task-ticker-track"), "Cards must render single-line scrolling ticker");
    assert!(c3.contains("正在汇总香港与深圳节点探针结果"), "Lead card ticker must show live progress");
    assert!(c3.contains("执行远端健康检查命令并解析返回值"), "Worker card ticker must show live progress");
    assert!(c3.contains("+ 1 个进行中任务"), "3rd active task must collapse into compact overflow indicator");
    assert!(!c3.contains("v2-live-turn-box"), "Bulky v2-live-turn-box must NOT appear inline in session stream");
    assert!(!c3.contains("stream_live_strip"), "Bulky expanded live-strip tree must NOT appear inline in session stream");

    // Clicking a compact card drills into full detail with telemetry.
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "drill_task",
            "task_id": "rn-lead-1"
        }
    }));
    let drill = render_surface("c3");
    assert!(drill.contains(r#"data-drill-view="1""#), "Clicking card must open drill detail view");
    assert!(drill.contains("v2-live-turn-box"), "Full live telemetry box must render inside drill view");
    assert!(drill.contains("9.2K tok") && drill.contains("gpt-5.4"), "Drill view must render full live telemetry");
}

#[test]
fn v2_composer_renders_mutually_exclusive_queue_steer_button_and_lazy_tail_window() {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": 392,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);
    let boot_effects = boot["payload"]["httpEffects"]
        .as_array()
        .expect("boot httpEffects");
    let chat_init_url = boot_effects
        .iter()
        .find(|e| e["tag"] == "chat:global:ceo")
        .and_then(|e| e["request"]["url"].as_str())
        .expect("initial chat:global:ceo effect");
    assert!(
        chat_init_url.contains("limit=15"),
        "Initial V2 chat history fetch must use bounded tail limit=15, got {chat_init_url}"
    );

    // Default busy_input_mode is "steer" -> secondary button must be mutually exclusive Q ("submit-prompt-queue").
    let c4_default = render_surface("c4");
    assert!(
        c4_default.contains(r#"data-ui-act="submit-prompt-queue""#),
        "When default is steer, c4 must show mutually exclusive Q button (submit-prompt-queue)"
    );
    assert!(
        !c4_default.contains(r#"data-ui-act="submit-prompt-steer""#),
        "When default is steer, c4 must NOT show submit-prompt-steer"
    );

    let sub_default = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "submit_prompt", "text": "默认转向测试" }
    }));
    let default_body = sub_default["payload"]["httpEffects"]
        .as_array()
        .and_then(|a| a.iter().find(|e| e["tag"] == "chat_send"))
        .and_then(|e| e["request"]["bodyJson"].as_str())
        .expect("chat_send body");
    assert!(
        default_body.contains(r#""mode":"steer""#),
        "Default submit must send mode=steer when busy_input_mode=steer, got {default_body}"
    );

    let sub_alt_q = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "submit_prompt", "text": "互斥排队测试", "mode": "queue" }
    }));
    let q_body = sub_alt_q["payload"]["httpEffects"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|e| e["tag"] == "chat_send"))
        .and_then(|e| e["request"]["bodyJson"].as_str())
        .expect("chat_send body for queue");
    assert!(
        q_body.contains(r#""mode":"queue""#),
        "Secondary Q button submit must send mode=queue, got {q_body}"
    );

    // Switch runtime busyInputMode to "queue" -> secondary button flips to Steer ("submit-prompt-steer").
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({ "busyInputMode": "queue" }).to_string()
        }
    }));
    let c4_queue = render_surface("c4");
    assert!(
        c4_queue.contains(r#"data-ui-act="submit-prompt-steer""#),
        "When default is queue, c4 must show mutually exclusive Steer button (submit-prompt-steer)"
    );
    assert!(
        !c4_queue.contains(r#"data-ui-act="submit-prompt-queue""#),
        "When default is queue, c4 must NOT show submit-prompt-queue"
    );
    let sub_queue_default = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "submit_prompt", "text": "默认排队测试" }
    }));
    let queue_default_body = sub_queue_default["payload"]["httpEffects"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|e| e["tag"] == "chat_send"))
        .and_then(|e| e["request"]["bodyJson"].as_str())
        .expect("chat_send body for default queue");
    assert!(
        queue_default_body.contains(r#""mode":"queue""#),
        "Default submit must send mode=queue when busy_input_mode=queue, got {queue_default_body}"
    );

    // load_older_chat uses chunk limit=15.
    let msgs: Vec<Value> = (1..=15)
        .map(|i| json!({ "seq": 100 + i, "data": { "role": "user", "content": format!("msg-{i}") } }))
        .collect();
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:global:ceo",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({ "messages": msgs, "hasMoreBefore": true }).to_string()
        }
    }));
    let older = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "load_older_chat" }
    }));
    let older_url = older["payload"]["httpEffects"]
        .as_array()
        .and_then(|a| a.iter().find(|e| e["tag"] == "chat_older:global:ceo"))
        .and_then(|e| e["request"]["url"].as_str())
        .expect("chat_older effect");
    assert!(
        older_url.contains("limit=15"),
        "load_older_chat must use bounded chunk limit=15, got {older_url}"
    );
}
