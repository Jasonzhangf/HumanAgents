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
    assert!(c3.contains("v2-task-mini-tree"), "Bottom zone must render vertical registry tree");
    assert!(c3.contains("v2-task-tree-children"), "Tree must render indented children container");
    assert!(c3.contains("v2-task-tree-branch"), "Tree must render connector branch");
    assert_eq!(
        c3.matches("v2-task-mini-card").count(),
        3,
        "Bottom zone must render all 3 active tasks (Lead + Worker + Reviewer) in registry tree"
    );
    assert!(c3.contains(r#"data-drill-task="rn-lead-1""#), "Must include clickable Lead card");
    assert!(c3.contains(r#"data-drill-task="rn-worker-1""#), "Must include clickable Worker card");
    assert!(c3.contains(r#"data-drill-task="rn-rev-1""#), "Must include clickable Reviewer card");
    assert!(c3.contains(r#"data-tree-depth="0""#), "Lead card must be rendered at depth 0");
    assert!(c3.contains(r#"data-tree-depth="1""#), "Worker card must be rendered at depth 1");
    assert!(
        c3.contains(r#"data-parent-task-id="rn-lead-1""#),
        "Child cards must record parent task id"
    );
    assert!(
        c3.contains(r#"data-dispatched-children="2""#)
            && c3.contains(r#"data-running-children="1""#),
        "Lead card must report total and running dispatched child worker counts"
    );
    assert!(c3.contains("派发 2 · 运行 1"), "Lead card must display dispatched child badge");
    assert!(c3.contains("edge-live"), "Running child branch must carry edge-live connector class");
    assert!(c3.contains(r#"data-role-icon="agent_lead""#), "Lead card must render built-in cartoon lead icon");
    assert!(c3.contains(r#"data-role-icon="agent_worker""#), "Worker card must render built-in cartoon worker icon");
    assert!(c3.contains("v2-task-ticker") && c3.contains("v2-task-ticker-track"), "Cards must render single-line scrolling ticker");
    assert!(c3.contains("正在汇总香港与深圳节点探针结果"), "Lead card ticker must show live progress");
    assert!(c3.contains("执行远端健康检查命令并解析返回值"), "Worker card ticker must show live progress");
    assert!(!c3.contains("个进行中任务"), "3 active tasks must NOT be prematurely truncated");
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
fn session_bottom_zone_renders_all_concurrent_subagents_in_registry_tree() {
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
                        "id": "ws-rc",
                        "name": "routecodex",
                        "machineId": "local",
                        "cwd": "/srv/routecodex",
                        "projects": [
                            {
                                "id": "proj-rc",
                                "name": "routecodex",
                                "cwd": "/srv/routecodex",
                                "agents": [
                                    { "key": "proj-rc:explicit", "role": "explicit", "name": "交互 Agent" },
                                    { "key": "proj-rc:implicit", "role": "implicit", "name": "后台编排" }
                                ]
                            }
                        ]
                    }
                ]
            }).to_string()
        }
    }));

    let mut tasks = vec![json!({
        "taskId": "rn-lead-1",
        "title": "全面审计芯片化与表驱动收益",
        "status": "waiting",
        "runtimeStatus": "idle",
        "projectId": "proj-rc",
        "agentKey": "proj-rc:implicit",
        "updatedAt": "2026-12-23T03:00:00Z"
    })];
    for i in 1..=7 {
        tasks.push(json!({
            "taskId": format!("rn-w{i}"),
            "parentTaskId": "rn-lead-1",
            "subagentRole": "worker",
            "title": format!("W{i}: 并发子审计"),
            "status": "running",
            "runtimeStatus": "busy",
            "projectId": "proj-rc",
            "agentKey": "proj-rc:implicit",
            "updatedAt": format!("2026-12-23T03:0{i}:00Z")
        }));
    }
    tasks.push(json!({
        "taskId": "rn-rev-1",
        "parentTaskId": "rn-lead-1",
        "subagentRole": "reviewer",
        "title": "独立复核报告",
        "status": "queued",
        "runtimeStatus": "idle",
        "projectId": "proj-rc",
        "agentKey": "proj-rc:implicit",
        "updatedAt": "2026-12-23T03:08:00Z"
    }));

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({ "tasksVersion": 99, "tasks": tasks }).to_string()
        }
    }));
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-rc" }
    }));

    let c3 = render_surface("c3");
    assert_eq!(
        c3.matches("v2-task-mini-card").count(),
        9,
        "1 Lead + 7 Workers + 1 Reviewer must ALL render"
    );
    assert!(c3.contains(r#"data-drill-task="rn-lead-1""#));
    assert!(c3.contains(r#"data-dispatched-children="8""#));
    assert!(c3.contains(r#"data-running-children="7""#));
    assert!(c3.contains("派发 8 · 运行 7"));
    for i in 1..=7 {
        let tid = format!("rn-w{i}");
        assert!(c3.contains(&format!(r#"data-drill-task="{tid}""#)), "Missing worker {tid}");
    }
    assert!(c3.contains(r#"data-drill-task="rn-rev-1""#), "Missing reviewer rn-rev-1");
    assert_eq!(
        c3.matches(r#"data-tree-depth="1""#).count(),
        8,
        "All 8 subagents must render at tree depth 1"
    );
    assert_eq!(
        c3.matches(r#"data-parent-task-id="rn-lead-1""#).count(),
        8,
        "All 8 subagents must reference rn-lead-1 as parent"
    );
    assert!(!c3.contains("+ 7 个进行中任务"), "Must not prematurely collapse 7 concurrent subagents");

    // Overflow capping only kicks in strictly above 16 active tasks.
    let mut many = vec![json!({
        "taskId": "rn-lead-big",
        "title": "大并发根任务",
        "status": "waiting",
        "runtimeStatus": "idle",
        "projectId": "proj-rc",
        "agentKey": "proj-rc:implicit",
        "updatedAt": "2026-12-23T04:00:00Z"
    })];
    for i in 1..=18 {
        many.push(json!({
            "taskId": format!("rn-bw{i}"),
            "parentTaskId": "rn-lead-big",
            "subagentRole": "worker",
            "title": format!("BW{i}"),
            "status": "running",
            "runtimeStatus": "busy",
            "projectId": "proj-rc",
            "agentKey": "proj-rc:implicit",
            "updatedAt": format!("2026-12-23T04:{i:02}:00Z")
        }));
    }
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({ "tasksVersion": 100, "tasks": many }).to_string()
        }
    }));
    let c3_big = render_surface("c3");
    assert_eq!(
        c3_big.matches("v2-task-mini-card").count(),
        16,
        "Above 16 tasks, compact tree must cap rendered cards at 16"
    );
    assert!(
        c3_big.contains("+ 3 个进行中任务"),
        "19 total tasks with cap 16 must show + 3 个进行中任务"
    );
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

#[test]
fn v2_compact_card_and_composer_tables_form_complete_disjoint_partitions() {
    use ha_types::{SubagentRole, TaskSnapshot};
    use ha_ui::{
        resolve_compact_card_child_badge, resolve_compact_card_scroll_class,
        resolve_compact_card_status_visual, resolve_compact_card_tree_node,
        resolve_task_cartoon_role_rule, resolve_v2_submit_mode,
        COMPACT_CARD_CHILD_BADGE_TABLE, COMPACT_CARD_PROGRESS_SOURCE_TABLE,
        COMPACT_CARD_SCROLL_CLASS_TABLE, COMPACT_CARD_STATUS_VISUAL_TABLE,
        COMPACT_CARD_TREE_NODE_TABLE, TASK_CARTOON_ROLE_TABLE,
        V2_SUBMIT_MODE_RESOLUTION_TABLE,
    };

    // 1. TASK_CARTOON_ROLE_TABLE covers every Option<SubagentRole> x is_tech_master_agent.
    let roles = [
        None,
        Some(SubagentRole::Worker),
        Some(SubagentRole::Reviewer),
        Some(SubagentRole::Auditor),
        Some(SubagentRole::TechMaster),
    ];
    for role in roles {
        for is_tm in [false, true] {
            let matched_count = TASK_CARTOON_ROLE_TABLE
                .iter()
                .filter(|r| {
                    r.subagent_role == role && r.is_tech_master_agent.is_none_or(|v| v == is_tm)
                })
                .count();
            assert_eq!(
                matched_count, 1,
                "TASK_CARTOON_ROLE_TABLE must match exactly 1 row for role={role:?} is_tm={is_tm}"
            );
            let snap: TaskSnapshot = serde_json::from_value(json!({
                "taskId": "t-role-test",
                "title": "role test",
                "directive": "verify role rule",
                "ownerEpoch": 1,
                "status": "running",
                "createdAt": "2026-12-21T00:00:00Z",
                "updatedAt": "2026-12-21T00:00:00Z",
                "subagentRole": role,
                "agentKey": if is_tm { "proj-a:tech_master" } else { "proj-a:implicit" }
            }))
            .expect("valid TaskSnapshot json");
            let resolved = resolve_task_cartoon_role_rule(&snap);
            assert_eq!(resolved.subagent_role, role);
        }
    }

    // 2. COMPACT_CARD_STATUS_VISUAL_TABLE covers all 16 (is_attention, is_alert_dot, is_live_dot, is_actively_handling) tuples.
    for is_attn in [false, true] {
        for is_alert in [false, true] {
            for is_live in [false, true] {
                for is_handling in [false, true] {
                    let matched_count = COMPACT_CARD_STATUS_VISUAL_TABLE
                        .iter()
                        .filter(|r| {
                            r.is_attention.is_none_or(|v| v == is_attn)
                                && r.is_alert_dot.is_none_or(|v| v == is_alert)
                                && r.is_live_dot.is_none_or(|v| v == is_live)
                                && r.is_actively_handling.is_none_or(|v| v == is_handling)
                        })
                        .count();
                    assert_eq!(
                        matched_count, 1,
                        "COMPACT_CARD_STATUS_VISUAL_TABLE must match exactly 1 row for attn={is_attn} alert={is_alert} live={is_live} handling={is_handling}"
                    );
                }
            }
        }
    }
    assert_eq!(resolve_compact_card_status_visual(true, "idle", false).priority_tier, 0);
    assert_eq!(resolve_compact_card_status_visual(false, "alert", false).priority_tier, 0);
    assert_eq!(resolve_compact_card_status_visual(false, "live", false).priority_tier, 1);
    assert_eq!(resolve_compact_card_status_visual(false, "idle", false).priority_tier, 2);
    assert!(resolve_compact_card_status_visual(false, "live", false).always_scroll);
    assert!(!resolve_compact_card_status_visual(false, "idle", false).always_scroll);

    // 3. Scroll class table covers both booleans.
    assert_eq!(COMPACT_CARD_SCROLL_CLASS_TABLE.len(), 2);
    assert_eq!(resolve_compact_card_scroll_class(true), " is-scrolling");
    assert_eq!(resolve_compact_card_scroll_class(false), "");

    // 4. Progress source table has ordered extractors ending in fallback_status.
    assert_eq!(COMPACT_CARD_PROGRESS_SOURCE_TABLE.len(), 8);
    assert_eq!(COMPACT_CARD_PROGRESS_SOURCE_TABLE[0].id, "live_step_title");
    assert_eq!(
        COMPACT_CARD_PROGRESS_SOURCE_TABLE.last().unwrap().id,
        "fallback_status"
    );

    // 5. V2_SUBMIT_MODE_RESOLUTION_TABLE covers all explicit_mode x default_busy_mode combinations.
    assert_eq!(V2_SUBMIT_MODE_RESOLUTION_TABLE.len(), 4);
    for explicit in [None, Some(""), Some("steer"), Some("queue"), Some("other")] {
        for default_mode in ["steer", "queue", "other"] {
            let expected = match explicit {
                Some("steer") => "steer",
                Some("queue") => "queue",
                _ if default_mode == "queue" => "queue",
                _ => "steer",
            };
            assert_eq!(
                resolve_v2_submit_mode(explicit, default_mode),
                expected,
                "explicit={explicit:?} default={default_mode}"
            );
        }
    }

    // 6. COMPACT_CARD_CHILD_BADGE_TABLE covers all (has_children x has_running) combinations.
    assert_eq!(COMPACT_CARD_CHILD_BADGE_TABLE.len(), 3);
    for has_children in [false, true] {
        for has_running in [false, true] {
            let hits = COMPACT_CARD_CHILD_BADGE_TABLE
                .iter()
                .filter(|r| {
                    r.has_children.is_none_or(|v| v == has_children)
                        && r.has_running_children.is_none_or(|v| v == has_running)
                })
                .count();
            assert_eq!(hits, 1, "child badge table must match 1 row for {has_children}/{has_running}");
        }
    }
    assert!(resolve_compact_card_child_badge(0, 0).is_none());
    assert_eq!(resolve_compact_card_child_badge(2, 1).as_deref(), Some("派发 2 · 运行 1"));
    assert_eq!(resolve_compact_card_child_badge(2, 0).as_deref(), Some("派发 2"));

    // 7. COMPACT_CARD_TREE_NODE_TABLE covers all (is_child x has_visible_children x is_last_branch).
    for is_child in [false, true] {
        for has_vis in [false, true] {
            for is_last in [false, true] {
                let hits = COMPACT_CARD_TREE_NODE_TABLE
                    .iter()
                    .filter(|r| {
                        r.is_child.is_none_or(|v| v == is_child)
                            && r.has_visible_children.is_none_or(|v| v == has_vis)
                            && r.is_last_branch.is_none_or(|v| v == is_last)
                    })
                    .count();
                assert_eq!(hits, 1, "tree node table must match 1 row for {is_child}/{has_vis}/{is_last}");
            }
        }
    }
    assert_eq!(resolve_compact_card_tree_node(false, true, false).depth, 0);
    assert_eq!(resolve_compact_card_tree_node(true, false, true).depth, 1);
    assert!(resolve_compact_card_tree_node(true, false, true).node_cls.contains("is-last"));
}

#[test]
fn v2_left_rail_refreshes_state_snapshot_on_task_sse_and_reconciles_subagents_preserving_history() {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": 1280,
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
                "workspaces": [{
                    "id": "ws-rc",
                    "name": "routecodex",
                    "machineId": "local",
                    "cwd": "/srv/routecodex",
                    "projects": [{
                        "id": "proj-rc",
                        "name": "routecodex",
                        "cwd": "/srv/routecodex",
                        "agents": [
                            { "key": "proj-rc:explicit", "role": "explicit", "name": "交互 Agent" },
                            { "key": "proj-rc:implicit", "role": "implicit", "name": "后台编排" }
                        ]
                    }]
                }]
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
                "tasksVersion": 10,
                "tasks": [
                    {
                        "taskId": "rc-hist-1",
                        "title": "已完成的审计历史任务",
                        "status": "succeeded",
                        "projectId": "proj-rc",
                        "agentKey": "proj-rc:implicit",
                        "updatedAt": "2026-12-22T00:00:00Z"
                    },
                    {
                        "taskId": "rc-lead-1",
                        "title": "并发审计主任务",
                        "status": "running",
                        "runtimeStatus": "busy",
                        "projectId": "proj-rc",
                        "agentKey": "proj-rc:implicit",
                        "updatedAt": "2026-12-23T03:00:00Z"
                    }
                ]
            }).to_string()
        }
    }));

    // 1. Bare task.created must queue state_snapshot.
    let sse_bare = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 601,
            "data_json": json!({
                "kind": "task.created",
                "taskId": "rc-w1"
            }).to_string()
        }
    }));
    let bare_tags = effect_tags(&sse_bare);
    assert!(
        bare_tags.contains(&"state_snapshot"),
        "bare task.created must queue state_snapshot, got {bare_tags:?}"
    );

    // 2. Inline lifecycle transition (task.waiting when Lead yields for spawned workers) must queue state_snapshot.
    let sse_inline = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 602,
            "data_json": json!({
                "kind": "task.waiting",
                "task": {
                    "taskId": "rc-lead-1",
                    "title": "并发审计主任务",
                    "status": "waiting",
                    "runtimeStatus": "idle",
                    "projectId": "proj-rc",
                    "agentKey": "proj-rc:implicit",
                    "updatedAt": "2026-12-23T03:01:00Z"
                }
            }).to_string()
        }
    }));
    let inline_tags = effect_tags(&sse_inline);
    assert!(
        inline_tags.contains(&"state_snapshot"),
        "inline task.waiting lifecycle transition must queue state_snapshot, got {inline_tags:?}"
    );

    // 3. Ingest state_snapshot with Lead + 7 concurrent running Workers.
    let mut active_tasks = vec![json!({
        "taskId": "rc-lead-1",
        "title": "并发审计主任务",
        "status": "waiting",
        "runtimeStatus": "idle",
        "projectId": "proj-rc",
        "agentKey": "proj-rc:implicit",
        "updatedAt": "2026-12-23T03:01:00Z"
    })];
    let mut active_ids = vec!["rc-lead-1".to_string()];
    for i in 1..=7 {
        let tid = format!("rc-w{i}");
        active_ids.push(tid.clone());
        active_tasks.push(json!({
            "taskId": tid,
            "parentTaskId": "rc-lead-1",
            "subagentRole": "worker",
            "title": format!("W{i}: 并发子审计"),
            "status": "running",
            "runtimeStatus": "busy",
            "projectId": "proj-rc",
            "agentKey": "proj-rc:implicit",
            "updatedAt": format!("2026-12-23T03:0{i}:00Z")
        }));
    }
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "state_snapshot",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({
                "tasksVersion": 11,
                "projection": {
                    "agents": {
                        "proj-rc:implicit": {
                            "runtimeStatus": "busy",
                            "liveCount": 7,
                            "reasoningCount": 7,
                            "waitingCount": 0,
                            "activeTaskIds": active_ids
                        }
                    }
                },
                "activeTasks": active_tasks
            }).to_string()
        }
    }));

    // 4. Left rail (c2) must display Lead + ALL 7 concurrent Workers under 后台编排.
    let c2 = render_surface("c2");
    assert!(c2.contains("rc-lead-1"), "c2 must show Lead rc-lead-1");
    for i in 1..=7 {
        let tid = format!("rc-w{i}");
        assert!(c2.contains(&tid), "c2 must show concurrent worker {tid}");
    }

    // 5. History panel (c6) must preserve rc-hist-1 across state_snapshot active-slice reconciliation.
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-rc" }
    }));
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "history" }
    }));
    let c6 = render_surface("c6");
    assert!(
        c6.contains("已完成的审计历史任务"),
        "state_snapshot active-slice reconciliation must NOT wipe terminal history task rc-hist-1"
    );
}

#[test]
fn closed_and_terminal_failed_tasks_route_to_history_and_never_flood_live_session_or_rail() {
    use ha_types::task_projection_core::{
        classify_task_timeline_bucket, is_task_currently_active, task_has_attention_flag,
        TaskTimelineBucket,
    };
    use ha_types::TaskSnapshot;

    let mk = |id: &str, status: &str, stage: Option<&str>| -> TaskSnapshot {
        let mut v = json!({
            "taskId": id,
            "title": id,
            "directive": "test",
            "projectId": "proj-rc",
            "agentKey": "proj-rc:implicit",
            "ownerEpoch": 1,
            "status": status,
            "createdAt": "2026-12-21T00:00:00Z",
            "updatedAt": "2026-12-21T08:04:43Z"
        });
        if let Some(st) = stage {
            v["stage"] = json!(st);
        }
        serde_json::from_value(v).expect("valid TaskSnapshot")
    };

    let closed_failed = mk("rc-cf", "failed", Some("closed"));
    assert_eq!(classify_task_timeline_bucket(&closed_failed), TaskTimelineBucket::History);
    assert!(!is_task_currently_active(&closed_failed));
    assert!(!task_has_attention_flag(&closed_failed));

    let terminal_failed = mk("rc-tf", "failed", None);
    assert_eq!(classify_task_timeline_bucket(&terminal_failed), TaskTimelineBucket::History);
    assert!(!is_task_currently_active(&terminal_failed));
    assert!(!task_has_attention_flag(&terminal_failed));

    let active_blocked = mk("rc-ab", "blocked", Some("executing"));
    assert_eq!(classify_task_timeline_bucket(&active_blocked), TaskTimelineBucket::Attention);
    assert!(is_task_currently_active(&active_blocked));

    let closed_blocked = mk("rc-cb", "blocked", Some("closed"));
    assert_eq!(classify_task_timeline_bucket(&closed_blocked), TaskTimelineBucket::History);
    assert!(!is_task_currently_active(&closed_blocked));

    let rfr = mk("rc-rfr", "ready_for_review", Some("ready_for_review"));
    assert_eq!(classify_task_timeline_bucket(&rfr), TaskTimelineBucket::Attention);
    assert!(is_task_currently_active(&rfr));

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
                "workspaces": [{
                    "id": "ws-rc",
                    "name": "routecodex",
                    "machineId": "local",
                    "cwd": "/srv/routecodex",
                    "projects": [{
                        "id": "proj-rc",
                        "name": "routecodex",
                        "cwd": "/srv/routecodex",
                        "agents": [
                            { "key": "proj-rc:explicit", "role": "explicit", "name": "交互 Agent" },
                            { "key": "proj-rc:implicit", "role": "implicit", "name": "后台编排" }
                        ]
                    }]
                }]
            }).to_string()
        }
    }));

    let mut tasks = Vec::new();
    for i in 1..=5 {
        tasks.push(json!({
            "taskId": format!("rc-dead-{i}"),
            "title": format!("历史已关闭失败任务 {i}"),
            "status": "failed",
            "stage": "closed",
            "runtimeStatus": "offline",
            "projectId": "proj-rc",
            "agentKey": "proj-rc:implicit",
            "updatedAt": "2026-12-21T08:04:43Z"
        }));
    }
    tasks.push(json!({
        "taskId": "rc-lead-live",
        "title": "活跃主任务",
        "status": "waiting",
        "stage": "executing",
        "runtimeStatus": "idle",
        "projectId": "proj-rc",
        "agentKey": "proj-rc:implicit",
        "updatedAt": "2026-12-23T09:16:54Z"
    }));
    tasks.push(json!({
        "taskId": "rc-worker-live",
        "parentTaskId": "rc-lead-live",
        "subagentRole": "worker",
        "title": "活跃子任务",
        "status": "running",
        "stage": "executing",
        "runtimeStatus": "busy",
        "projectId": "proj-rc",
        "agentKey": "proj-rc:implicit",
        "updatedAt": "2026-12-23T09:44:35Z"
    }));

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": json!({ "tasksVersion": 200, "tasks": tasks }).to_string()
        }
    }));
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-rc" }
    }));

    let c3 = render_surface("c3");
    assert_eq!(
        c3.matches("v2-task-mini-card").count(),
        2,
        "c3 live dock must render ONLY the 2 real active tasks, not historical closed failed tasks"
    );
    assert!(c3.contains(r#"data-drill-task="rc-lead-live""#));
    assert!(c3.contains(r#"data-drill-task="rc-worker-live""#));
    for i in 1..=5 {
        let tid = format!("rc-dead-{i}");
        assert!(!c3.contains(&tid), "closed failed task {tid} must NOT appear in c3 live dock");
    }

    let c2 = render_surface("c2");
    assert!(c2.contains("rc-lead-live"));
    assert!(c2.contains("rc-worker-live"));
    for i in 1..=5 {
        let tid = format!("rc-dead-{i}");
        assert!(!c2.contains(&tid), "closed failed task {tid} must NOT appear in c2 left rail");
    }
    let rc_idx = c2.find("proj-rc").expect("routecodex in c2");
    let rc_slice = &c2[rc_idx..rc_idx.saturating_add(450).min(c2.len())];
    assert!(
        !rc_slice.contains("待确认"),
        "routecodex header must NOT show false 待确认 alert from closed failed tasks: {rc_slice}"
    );

    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "history" }
    }));
    let c6 = render_surface("c6");
    assert!(
        c6.contains("历史已关闭失败任务 1"),
        "closed failed tasks must remain visible inside History panel c6"
    );
}
