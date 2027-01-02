use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn dispatch(v: Value) -> Value {
    let raw = dispatch_ui_command_json(&v.to_string());
    serde_json::from_str(&raw).expect("valid wasm json response")
}

fn boot_project_fi() {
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
}

fn render_c3() -> String {
    dispatch(json!({
        "cmd": "render_surface",
        "surface": "c3"
    }))["payload"]["html"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[test]
fn task_error_table_and_inline_recovery_card_render_in_main_stream() {
    boot_project_fi();

    let tasks = json!({
        "tasks": [{
            "taskId": "task-err-1",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "currentOwner": "proj-fi:explicit",
            "sessionId": "main",
            "title": "修复 provider 流式中断",
            "status": "failed",
            "stage": "blocked_escalated",
            "error": {
                "code": "agy.non_retryable",
                "message": "上游配额已耗尽，请切换模型",
                "retryable": false
            },
            "createdAt": "2026-12-27T01:00:00Z",
            "updatedAt": "2026-12-27T01:05:00Z"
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
            "taskId": "task-err-1",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "currentOwner": "proj-fi:explicit",
            "sessionId": "main",
            "title": "修复 provider 流式中断",
            "status": "failed",
            "stage": "blocked_escalated",
            "createdAt": "2026-12-27T01:00:00Z",
            "updatedAt": "2026-12-27T01:05:00Z"
        },
        "journal": [
            {
                "kind": "task.error",
                "ts": "2026-12-27T01:05:00Z",
                "data": {
                    "code": "agy.non_retryable",
                    "message": "上游配额已耗尽，请切换模型",
                    "recoveryClass": "recoverable_with_provider_switch"
                }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:task-err-1",
            "status_code": 200,
            "content_type": "application/json",
            "body": detail.to_string()
        }
    }));

    let c3 = render_c3();
    let interactive_pane = c3
        .split(r#"data-session-pane="interactive""#)
        .nth(1)
        .unwrap_or(&c3)
        .split(r#"data-session-pane="board""#)
        .next()
        .unwrap_or(&c3);
    assert!(
        interactive_pane.contains(r#"data-inline-error-task="task-err-1""#),
        "failed task must stay visible inline with error card: {interactive_pane}"
    );
    assert!(
        interactive_pane.contains("上游配额已耗尽，请切换模型"),
        "inline error card must display error message: {interactive_pane}"
    );
    assert!(
        interactive_pane.contains("项目有可用 Provider 时将自动恢复继续"),
        "recoverable root error card must display calm auto-recovery note: {interactive_pane}"
    );
    assert!(
        interactive_pane.contains("立即重试"),
        "recoverable root error card must offer subtle immediate retry button: {interactive_pane}"
    );
    assert!(
        interactive_pane.contains(r#"data-task-act="resume" data-tid="task-err-1""#),
        "inline error card must provide direct resume/retry trigger: {interactive_pane}"
    );
    assert!(
        interactive_pane.contains(r#"data-drill-task="task-err-1""#),
        "inline error card must provide trace drill button: {interactive_pane}"
    );
    assert!(
        !interactive_pane.contains(r#"data-task-act="stop" data-tid="task-err-1""#),
        "failed task must not render a stop button: {interactive_pane}"
    );
}

#[test]
fn closed_historical_failure_without_error_stays_hidden_from_inline_stream() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [
            {
                "taskId": "rc-old-fail-1",
                "title": "历史失败任务 PR883",
                "status": "failed",
                "stage": "closed",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:implicit",
                "updatedAt": "2026-12-21T08:04:43Z"
            },
            {
                "taskId": "rc-live-1",
                "title": "当前活跃运行任务",
                "status": "running",
                "stage": "executing",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:implicit",
                "updatedAt": "2026-12-23T09:44:35Z"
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
            "body": tasks.to_string()
        }
    }));
    let c3 = render_c3();
    let interactive_pane = c3
        .split(r#"data-session-pane="interactive""#)
        .nth(1)
        .unwrap_or(&c3)
        .split(r#"data-session-pane="board""#)
        .next()
        .unwrap_or(&c3);
    assert!(
        interactive_pane.contains("进行中（1）"),
        "interactive pane must surface the active live-task section: {interactive_pane}"
    );
    assert!(
        !interactive_pane.contains("rc-old-fail-1"),
        "closed historical failed task without error/anomaly must stay out of interactive pane: {interactive_pane}"
    );
}

#[test]
fn disconnected_running_task_freezes_indicator_and_omits_ticking_timer() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [{
            "taskId": "task-disc-1",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "sessionId": "main",
            "title": "长程推理任务",
            "status": "running",
            "stage": "executing",
            "createdAt": "2026-12-27T02:00:00Z",
            "updatedAt": "2026-12-27T02:05:00Z"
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
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "note_live_connection", "ok": false }
    }));

    let c3 = render_c3();
    let interactive_pane = c3
        .split(r#"data-session-pane="interactive""#)
        .nth(1)
        .unwrap_or(&c3)
        .split(r#"data-session-pane="board""#)
        .next()
        .unwrap_or(&c3);
    assert!(
        interactive_pane.contains("连接已断开 · 状态待同步"),
        "disconnected running task must show disconnect banner: {interactive_pane}"
    );
    assert!(
        interactive_pane.contains(r#"data-live-disconnected="true""#),
        "disconnected running task must carry disconnected liveness marker: {interactive_pane}"
    );
    assert!(
        !interactive_pane.contains("v2-live-step-svg is-spinning"),
        "disconnected running task must not spin: {interactive_pane}"
    );
}

#[test]
fn task_detail_ignores_non_human_input_for_open_ask_user_and_falls_back_error_text() {
    boot_project_fi();
    let task_meta = json!({
        "tasks": [{
            "taskId": "task-ask-guard",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "sessionId": "main",
            "title": "等待人工拍板",
            "status": "waiting",
            "stage": "waiting_user",
            "createdAt": "2026-12-27T03:00:00Z",
            "updatedAt": "2026-12-27T03:00:01Z"
        }]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": task_meta.to_string()
        }
    }));
    let payload = json!({
        "task": {
            "taskId": "task-ask-guard",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "sessionId": "main",
            "title": "等待人工拍板",
            "status": "waiting"
        },
        "journal": [
            {
                "kind": "tool.call",
                "ts": "2026-12-27T03:00:00Z",
                "data": {
                    "name": "ask.user",
                    "arguments": {
                        "question": "是否执行数据库迁移？",
                        "options": ["执行", "取消"]
                    }
                }
            },
            {
                "kind": "tool.result",
                "ts": "2026-12-27T03:00:01Z",
                "data": { "name": "ask.user", "ok": true, "output": "{\"question\":\"是否执行数据库迁移？\"}" }
            },
            {
                "kind": "task.input",
                "ts": "2026-12-27T03:00:05Z",
                "data": { "source": "managed_exec", "input": "exec timeout after 30s" }
            },
            {
                "kind": "task.input",
                "ts": "2026-12-27T03:00:06Z",
                "data": { "source": "task_outcome", "input": "subtask finished" }
            },
            {
                "kind": "task.input",
                "ts": "2026-12-27T03:00:07Z",
                "data": { "source": "ticket_wakeup", "input": "ticket ping" }
            },
            {
                "kind": "task.input",
                "ts": "2026-12-27T03:00:08Z",
                "data": { "source": "user", "isHumanOrigin": false, "input": "system note" }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:task-ask-guard",
            "status_code": 200,
            "content_type": "application/json",
            "body": payload.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "live_stream:task-ask-guard" }
    }));
    let c3 = render_c3();
    assert!(c3.contains("等待您的回复"), "non-human inputs must leave ask_user waiting: {c3}");
    assert!(!c3.contains("已收到您的回复"), "non-human inputs must NOT mark ask_user answered: {c3}");
    assert!(!c3.contains("exec timeout after 30s"), "non-human input text must not appear as answer: {c3}");
    assert!(!c3.contains("subtask finished"), "task_outcome input must not appear as answer: {c3}");
    assert!(!c3.contains("ticket ping"), "ticket_wakeup input must not appear as answer: {c3}");

    // Now simulate a genuine human reply and a terminal task.error without snap.error.
    let mut payload2 = payload.clone();
    payload2["journal"].as_array_mut().unwrap().push(json!({
        "kind": "task.input",
        "ts": "2026-12-27T03:01:00Z",
        "data": { "source": "chat", "isHumanOrigin": true, "input": "取消迁移" }
    }));
    payload2["journal"].as_array_mut().unwrap().push(json!({
        "kind": "task.error",
        "ts": "2026-12-27T03:01:10Z",
        "data": { "message": "模型请求被拒绝", "recoveryClass": "requires_user_decision" }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:task-ask-guard",
            "status_code": 200,
            "content_type": "application/json",
            "body": payload2.to_string()
        }
    }));
    let c3_after = render_c3();
    assert!(c3_after.contains("已收到您的回复"), "human input must resolve ask_user: {c3_after}");
    assert!(c3_after.contains("取消迁移"), "human answer text must appear: {c3_after}");
    assert!(c3_after.contains("模型请求被拒绝"), "task.error journal fallback must populate error_text: {c3_after}");
    assert!(c3_after.contains("需要凭证或人工确认"), "journal recoveryClass must drive hint: {c3_after}");
}

#[test]
fn sse_error_stalled_and_anomaly_populate_and_clear_store_and_trigger_refreshes() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [
            {
                "taskId": "task-sse-err",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "sessionId": "main",
                "title": "SSE 错误任务",
                "status": "running",
                "stage": "executing",
                "createdAt": "2026-12-27T03:00:00Z",
                "updatedAt": "2026-12-27T03:00:01Z"
            },
            {
                "taskId": "task-stalled-1",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "sessionId": "main",
                "title": "停滞检测任务",
                "status": "running",
                "stage": "executing",
                "createdAt": "2026-12-27T03:00:00Z",
                "updatedAt": "2026-12-27T03:00:02Z"
            },
            {
                "taskId": "task-anom-1",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "sessionId": "main",
                "title": "状态异常任务",
                "status": "running",
                "stage": "executing",
                "createdAt": "2026-12-27T03:00:00Z",
                "updatedAt": "2026-12-27T03:00:03Z"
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
            "body": tasks.to_string()
        }
    }));

    // Seed reasoning stream buffer, then verify task.error clears it and triggers refreshes.
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 9,
            "data_json": json!({
                "seq": 9,
                "kind": "model.text",
                "data": { "taskId": "task-sse-err", "reasoningDelta": "暂态思考片段" }
            }).to_string()
        }
    }));
    let err_res = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 10,
            "data_json": json!({
                "seq": 10,
                "kind": "task.error",
                "data": {
                    "taskId": "task-sse-err",
                    "message": "远端连接超时",
                    "recoveryClass": "recoverable_infra"
                }
            }).to_string()
        }
    }));
    let tags: Vec<&str> = err_res["payload"]["httpEffects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["tag"].as_str())
        .collect();
    assert!(tags.contains(&"state_snapshot"), "expected state_snapshot refresh: {tags:?}");
    assert!(tags.contains(&"live_journal:task-sse-err"), "expected task detail refresh: {tags:?}");
    assert!(tags.iter().any(|t| t.starts_with("chat:")), "expected chat refresh: {tags:?}");

    let c3 = render_c3();
    assert!(c3.contains("远端连接超时"), "task.error SSE must surface immediately in c3: {c3}");
    assert!(!c3.contains("暂态思考片段"), "task.error must clear task_live_reasoning_stream: {c3}");

    // task.started clears anomaly
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 11,
            "data_json": json!({ "seq": 11, "kind": "task.started", "data": { "taskId": "task-sse-err" } }).to_string()
        }
    }));
    assert!(!render_c3().contains("远端连接超时"));

    // task.stalled & task.state_anomaly must NOT surface user-facing anomaly banners or cards
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 12,
            "data_json": json!({ "seq": 12, "kind": "task.stalled", "data": { "taskId": "task-stalled-1" } }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "update",
            "seq": 13,
            "data_json": json!({
                "seq": 13,
                "kind": "task.state_anomaly",
                "data": { "taskId": "task-anom-1", "reason": "delivery_cas_exhausted" }
            }).to_string()
        }
    }));
    let c3_anom = render_c3();
    assert!(!c3_anom.contains("任务长时间无进展"), "task.stalled must not surface banner: {c3_anom}");
    assert!(!c3_anom.contains("delivery_cas_exhausted"), "task.state_anomaly must not surface banner: {c3_anom}");
    assert!(!c3_anom.contains(">状态异常<"), "must not render 状态异常 badge: {c3_anom}");
    assert!(!c3_anom.contains("v2-live-error-card"), "running tasks must not render inline error cards: {c3_anom}");
}

#[test]
fn stalled_journal_step_renders_error_head_and_reason() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [{
            "taskId": "task-stall-ui",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "sessionId": "main",
            "title": "慢查询分析",
            "status": "running",
            "stage": "executing",
            "createdAt": "2026-12-27T04:00:00Z",
            "updatedAt": "2026-12-27T04:10:00Z"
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
            "taskId": "task-stall-ui",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "sessionId": "main",
            "title": "慢查询分析",
            "status": "running",
            "stage": "executing",
            "createdAt": "2026-12-27T04:00:00Z",
            "updatedAt": "2026-12-27T04:10:00Z"
        },
        "journal": [
            {
                "kind": "task.stalled",
                "ts": "2026-12-27T04:10:00Z",
                "data": { "reason": "超过 10 分钟无新进展" }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:task-stall-ui",
            "status_code": 200,
            "content_type": "application/json",
            "body": detail.to_string()
        }
    }));
    let c3 = render_c3();
    assert!(!c3.contains(r#"class="v2-live-stream-head is-error""#), "stalled journal step must not turn stream head red: {c3}");
    assert!(!c3.contains("v2-live-error-card"), "stalled journal step must not render error card: {c3}");
    assert!(!c3.contains("状态异常"), "stalled journal step must not render 状态异常: {c3}");
}

#[test]
fn child_failure_renders_subdued_note_without_resume_button_and_nonlive_child_hidden() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [
            {
                "taskId": "task-root-live",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "sessionId": "main",
                "title": "主任务进行中",
                "status": "running",
                "stage": "executing",
                "createdAt": "2026-12-27T05:00:00Z",
                "updatedAt": "2026-12-27T05:05:00Z"
            },
            {
                "taskId": "task-child-failed",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "parentTaskId": "task-root-live",
                "sessionId": "main",
                "title": "独立复核固定候选",
                "status": "failed",
                "stage": "blocked_escalated",
                "error": {
                    "code": "dependency_failed",
                    "message": "上游依赖任务已失败或停止 (task-5734b513)",
                    "retryable": false,
                    "recoveryClass": "terminal_logic"
                },
                "createdAt": "2026-12-27T05:01:00Z",
                "updatedAt": "2026-12-27T05:06:00Z"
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
            "body": tasks.to_string()
        }
    }));
    let c3 = render_c3();
    let interactive_pane = c3
        .split(r#"data-session-pane="interactive""#)
        .nth(1)
        .unwrap_or(&c3)
        .split(r#"data-session-pane="board""#)
        .next()
        .unwrap_or(&c3);
    assert!(
        !interactive_pane.contains(r#"data-inline-error-task="task-child-failed""#),
        "non-live failed child must not be promoted as standalone error card: {interactive_pane}"
    );
    assert!(
        !interactive_pane.contains(r#"data-task-act="resume" data-tid="task-child-failed""#),
        "child task must never show a user-facing resume button: {interactive_pane}"
    );
}

#[test]
fn resume_action_dispatches_reopen_for_failed_and_resume_for_waiting() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [
            {
                "taskId": "task-term-fail",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "sessionId": "main",
                "title": "终态失败主任务",
                "status": "failed",
                "createdAt": "2026-12-27T05:00:00Z",
                "updatedAt": "2026-12-27T05:01:00Z"
            },
            {
                "taskId": "task-live-wait",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "sessionId": "main",
                "title": "等待中主任务",
                "status": "waiting",
                "createdAt": "2026-12-27T05:00:00Z",
                "updatedAt": "2026-12-27T05:01:00Z"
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
            "body": tasks.to_string()
        }
    }));

    let fail_resp = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "task_op", "task_id": "task-term-fail", "op": "resume" }
    }));
    let fail_req = &fail_resp["payload"]["httpEffects"][0]["request"];
    assert_eq!(
        fail_req["routeKey"].as_str(),
        Some("task.reopen"),
        "resuming a Failed root task must dispatch HTTP reopen, got: {fail_resp}"
    );
    assert!(fail_req["bodyJson"].as_str().unwrap_or("").contains("reopen"));

    let wait_resp = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "task_op", "task_id": "task-live-wait", "op": "resume" }
    }));
    let wait_req = &wait_resp["payload"]["httpEffects"][0]["request"];
    assert_eq!(
        wait_req["routeKey"].as_str(),
        Some("task.resume"),
        "resuming a Waiting root task must dispatch HTTP resume, got: {wait_resp}"
    );
    assert!(
        wait_req["bodyJson"].as_str().unwrap_or("").contains("resume"),
        "expected resume body"
    );
}

#[test]
fn reopened_running_task_clears_stale_turn_hard_timeout_error_card() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [{
            "taskId": "task-reopened-1",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "sessionId": "main",
            "title": "长耗时本地推理",
            "status": "running",
            "stage": "executing",
            "createdAt": "2026-12-28T04:00:00Z",
            "updatedAt": "2026-12-28T05:00:00Z"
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
            "taskId": "task-reopened-1",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "sessionId": "main",
            "title": "长耗时本地推理",
            "status": "running",
            "stage": "executing",
            "createdAt": "2026-12-28T04:00:00Z",
            "updatedAt": "2026-12-28T05:00:00Z"
        },
        "journal": [
            {
                "kind": "task.failed",
                "ts": "2026-12-28T04:30:00Z",
                "data": {
                    "code": "turn_hard_timeout",
                    "reason": "turn_hard_timeout",
                    "message": "任务连续无真实进展超过静默超时上限 1800 秒"
                }
            },
            {
                "kind": "task.reopened",
                "ts": "2026-12-28T04:31:00Z",
                "data": { "reason": "user reopen" }
            },
            {
                "kind": "task.started",
                "ts": "2026-12-28T04:31:02Z",
                "data": {}
            },
            {
                "kind": "model.reasoning",
                "ts": "2026-12-28T04:31:10Z",
                "data": { "text": "继续分析..." }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "task_detail:task-reopened-1",
            "status_code": 200,
            "content_type": "application/json",
            "body": detail.to_string()
        }
    }));
    let c3 = render_c3();
    assert!(
        !c3.contains("静默超时上限 1800 秒"),
        "reopened running task must clear stale turn_hard_timeout error message: {c3}"
    );
    assert!(
        !c3.contains("turn_hard_timeout"),
        "reopened running task must clear stale turn_hard_timeout step: {c3}"
    );
}

#[test]
fn implicit_leader_and_stalled_running_task_never_render_state_anomaly_card() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [{
            "taskId": "task-imp-leader-stall",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:implicit",
            "creatorId": "proj-fi:explicit",
            "sessionId": "main",
            "title": "内部 Leader 任务",
            "status": "running",
            "stage": "executing",
            "createdAt": "2026-12-29T13:30:00Z",
            "updatedAt": "2026-12-29T13:49:39Z"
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
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "task.stalled",
            "data_json": json!({
                "taskId": "task-imp-leader-stall",
                "message": "任务已持续 300 秒无新事件（仅观测提醒，框架不强杀）"
            }).to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_sse_event",
            "event_name": "task.state_anomaly",
            "data_json": json!({
                "taskId": "task-imp-leader-stall",
                "reason": "delivery_cas_exhausted"
            }).to_string()
        }
    }));
    let c3 = render_c3();
    assert!(!c3.contains("状态异常"), "must never render 状态异常 badge: {c3}");
    assert!(!c3.contains("v2-live-error-card"), "must never render v2-live-error-card for running/internal task: {c3}");
    assert!(!c3.contains("恢复继续"), "must never render 恢复继续 button for internal/stalled task: {c3}");
    assert!(!c3.contains("v2-live-stream-head is-error"), "must never mark stalled running task head as error: {c3}");
}

#[test]
fn mini_daemon_last_error_wire_alias_renders_auto_recovery_without_failure_labels() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [{
            "taskId": "task-last-err-1",
            "projectId": "proj-fi",
            "agentKey": "proj-fi:explicit",
            "currentOwner": "proj-fi:explicit",
            "sessionId": "main",
            "title": "传输层临时中断",
            "status": "blocked",
            "stage": "blocked_escalated",
            "lastError": {
                "code": "transport_timeout",
                "message": "上游网关暂时超时，等待恢复",
                "retryable": true,
                "recoveryClass": "recoverable_infra"
            },
            "createdAt": "2027-01-01T01:00:00Z",
            "updatedAt": "2027-01-01T01:05:00Z"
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
    let c3 = render_c3();
    let interactive_pane = c3
        .split(r#"data-session-pane="interactive""#)
        .nth(1)
        .unwrap_or(&c3)
        .split(r#"data-session-pane="board""#)
        .next()
        .unwrap_or(&c3);
    assert!(
        interactive_pane.contains("等待自动恢复"),
        "lastError with recoverable_infra must render 等待自动恢复: {interactive_pane}"
    );
    assert!(
        interactive_pane.contains("上游网关暂时超时，等待恢复"),
        "lastError message must be deserialized and displayed: {interactive_pane}"
    );
    for forbidden in ["任务执行失败", "执行失败", "已失败"] {
        assert!(
            !interactive_pane.contains(forbidden),
            "must never render human-facing failure label '{forbidden}': {interactive_pane}"
        );
    }
}

#[test]
fn legacy_failed_and_blocked_without_error_never_render_failure_labels() {
    boot_project_fi();
    let tasks = json!({
        "tasks": [
            {
                "taskId": "task-leg-fail",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "currentOwner": "proj-fi:explicit",
                "sessionId": "main",
                "title": "历史中断任务",
                "status": "failed",
                "stage": "blocked_escalated",
                "createdAt": "2027-01-01T02:00:00Z",
                "updatedAt": "2027-01-01T02:05:00Z"
            },
            {
                "taskId": "task-leg-blk",
                "projectId": "proj-fi",
                "agentKey": "proj-fi:explicit",
                "currentOwner": "proj-fi:explicit",
                "sessionId": "main",
                "title": "历史暂停任务",
                "status": "blocked",
                "stage": "blocked_escalated",
                "createdAt": "2027-01-01T02:10:00Z",
                "updatedAt": "2027-01-01T02:15:00Z"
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
            "body": tasks.to_string()
        }
    }));
    let c3 = render_c3();
    let interactive_pane = c3
        .split(r#"data-session-pane="interactive""#)
        .nth(1)
        .unwrap_or(&c3)
        .split(r#"data-session-pane="board""#)
        .next()
        .unwrap_or(&c3);
    assert!(
        interactive_pane.contains("传输或运行中断，请查看轨迹了解详情。"),
        "failed without error must use interruption copy: {interactive_pane}"
    );
    assert!(
        interactive_pane.contains("当前执行暂停，等待处理，请查看轨迹了解详情。"),
        "blocked without error must use paused/waiting copy: {interactive_pane}"
    );
    for forbidden in ["任务执行失败", "执行失败", "已失败"] {
        assert!(
            !interactive_pane.contains(forbidden),
            "legacy failed/blocked without error must never render '{forbidden}': {interactive_pane}"
        );
    }
}
