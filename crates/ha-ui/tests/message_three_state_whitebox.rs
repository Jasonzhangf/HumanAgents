//! Whitebox tests for V2 three-state message bubble interaction (Idle / Selected / Inline Edit),
//! ultra-narrow dark scrollbar styling, and `隐式 Agent` / `隐式编排` -> `后台编排` display rename.
//! Bug: BUG-2026-1222-MSG-3STATE-SCROLLBAR-BG-ORCH

use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn call(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse json")
}

fn ingest_http(tag: &str, body: Value) -> Value {
    let res = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": tag,
            "status_code": 200,
            "content_type": "application/json",
            "body": body.to_string()
        }
    }));
    assert_eq!(res["ok"], true, "ingest_http_response({tag}) failed: {res}");
    res
}

fn render_surface(surface: &str) -> String {
    let res = call(json!({ "cmd": "render_surface", "surface": surface }));
    assert_eq!(res["ok"], true, "render_surface({surface}) failed: {res}");
    res["payload"]["html"].as_str().unwrap_or("").to_string()
}

#[test]
fn v2_message_interaction_tables_are_mece_disjoint_partitions() {
    use ha_ui::{
        resolve_v2_message_interaction, resolve_v2_message_transition,
        V2MessageInteractionState, V2MessageTransitionEvent, V2_MESSAGE_INTERACTION_TABLE,
        V2_MESSAGE_TRANSITION_TABLE,
    };

    // 2^4 = 16 states for V2_MESSAGE_INTERACTION_TABLE
    for is_editing in [false, true] {
        for is_selected in [false, true] {
            for has_seq in [false, true] {
                for more_open in [false, true] {
                    let hits = V2_MESSAGE_INTERACTION_TABLE
                        .iter()
                        .filter(|r| {
                            r.is_editing.is_none_or(|v| v == is_editing)
                                && r.is_selected.is_none_or(|v| v == is_selected)
                                && r.has_seq.is_none_or(|v| v == has_seq)
                                && r.more_open.is_none_or(|v| v == more_open)
                        })
                        .count();
                    assert_eq!(
                        hits, 1,
                        "V2_MESSAGE_INTERACTION_TABLE must match 1 rule for edit={is_editing} sel={is_selected} seq={has_seq} more={more_open}"
                    );
                    let resolved =
                        resolve_v2_message_interaction(is_editing, is_selected, has_seq, more_open);
                    if is_editing {
                        assert_eq!(resolved.state, V2MessageInteractionState::Editing);
                    } else if is_selected || more_open {
                        assert_eq!(resolved.state, V2MessageInteractionState::Selected);
                    } else {
                        assert_eq!(resolved.state, V2MessageInteractionState::Idle);
                    }
                }
            }
        }
    }

    // 3 * 6 * 2 = 36 states for V2_MESSAGE_TRANSITION_TABLE
    let states = [
        V2MessageInteractionState::Idle,
        V2MessageInteractionState::Selected,
        V2MessageInteractionState::Editing,
    ];
    let events = [
        V2MessageTransitionEvent::SelectToggle,
        V2MessageTransitionEvent::EnterEdit,
        V2MessageTransitionEvent::CancelEdit,
        V2MessageTransitionEvent::SubmitEdit,
        V2MessageTransitionEvent::ToggleMore,
        V2MessageTransitionEvent::Clear,
    ];
    for st in states {
        for ev in events {
            for same_turn in [false, true] {
                let hits = V2_MESSAGE_TRANSITION_TABLE
                    .iter()
                    .filter(|r| {
                        r.current_state.is_none_or(|v| v == st)
                            && r.event == ev
                            && r.same_turn.is_none_or(|v| v == same_turn)
                    })
                    .count();
                assert_eq!(
                    hits, 1,
                    "V2_MESSAGE_TRANSITION_TABLE must match 1 rule for state={st:?} event={ev:?} same={same_turn}"
                );
                let resolved = resolve_v2_message_transition(st, ev, same_turn);
                assert_eq!(resolved.event, ev);
            }
        }
    }
}

#[test]
fn v2_stream_renders_idle_selected_more_and_inline_edit_states() {
    call(json!({ "cmd": "boot", "viewport_width_px": 1280, "live_sync": true }));
    ingest_http(
        "workspaces",
        json!({
            "workspaces": [{
                "id": "ws-ha",
                "name": "humanagent",
                "cwd": "/Volumes/extension/code/humanagent",
                "projects": [{
                    "id": "proj-ha",
                    "name": "humanagent",
                    "agents": [
                        { "key": "proj-ha:explicit", "role": "explicit", "name": "交互 Agent" },
                        { "key": "proj-ha:implicit", "role": "implicit", "name": "隐式 Agent" }
                    ]
                }]
            }]
        }),
    );
    call(json!({ "cmd": "dispatch_action", "action": { "act": "select_project", "project_id": "proj-ha" } }));
    ingest_http(
        "chat:proj-ha:explicit",
        json!({
            "agentKey": "proj-ha:explicit",
            "sessionId": "main",
            "messages": [
                {
                    "seq": 12,
                    "ts": "2026-12-22T03:22:00Z",
                    "data": { "role": "user", "content": "不要并发，按标准方式推进" }
                },
                {
                    "seq": 13,
                    "ts": "2026-12-22T03:23:00Z",
                    "data": { "role": "assistant", "content": "好的，按标准方式推进。" }
                }
            ]
        }),
    );

    // 1. Idle (没选中): clean user bubble, hidden action bar without is-visible, no edit card, no verbose links.
    let idle_c3 = render_surface("c3");
    assert!(idle_c3.contains("不要并发，按标准方式推进"));
    assert!(idle_c3.contains(r#"class="v2-msg-action-bar is-user""#));
    assert!(!idle_c3.contains("is-msg-selected"), "Idle turn must not have is-msg-selected");
    assert!(!idle_c3.contains("is-msg-editing"), "Idle turn must not have is-msg-editing");
    assert!(!idle_c3.contains("v2-msg-edit-card"), "Idle turn must not render inline edit card");
    assert!(idle_c3.contains("data-copy-user-turn=\"live-seq-12\""));
    assert!(idle_c3.contains("data-edit-turn=\"live-seq-12\""));
    assert!(idle_c3.contains("data-more-turn=\"live-seq-12\""));
    assert!(idle_c3.contains("data-bop=\"agent:proj-ha:explicit:session_fork\""));
    assert!(!idle_c3.contains(">从此轮重跑<"), "Old verbose text link must be replaced with icon bar");
    assert!(!idle_c3.contains(">复制结论<"), "Old verbose text link must be replaced with icon bar");

    // 2. Selected (选中): action bar becomes is-visible with tooltips and timestamp.
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "message_interact", "event": "select_toggle", "turn_id": "live-seq-12", "text": "" }
    }));
    let sel_c3 = render_surface("c3");
    assert!(sel_c3.contains("is-msg-selected"), "Selected turn must carry is-msg-selected");
    assert!(sel_c3.contains("v2-msg-action-bar is-user is-visible"));
    assert!(sel_c3.contains("data-tooltip=\"复制\""));
    assert!(sel_c3.contains("data-tooltip=\"分叉\""));
    assert!(sel_c3.contains("data-tooltip=\"修改\""));
    assert!(sel_c3.contains("data-tooltip=\"更多\""));

    // 2b. Toggle More popover: shows 回填重跑 and 移除.
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "message_interact", "event": "toggle_more", "turn_id": "live-seq-12", "text": "" }
    }));
    let more_c3 = render_surface("c3");
    assert!(more_c3.contains("v2-msg-more-menu"));
    assert!(more_c3.contains("回填重跑"));
    assert!(more_c3.contains("移除"));

    // 3. Inline Edit (编辑态): full-width textarea pre-filled with prompt, 取消 and 发送.
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "message_interact", "event": "enter_edit", "turn_id": "live-seq-12", "text": "" }
    }));
    let edit_c3 = render_surface("c3");
    assert!(edit_c3.contains("is-msg-editing"));
    assert!(edit_c3.contains("v2-msg-edit-card"));
    assert!(edit_c3.contains("v2-msg-edit-input"));
    assert!(edit_c3.contains("不要并发，按标准方式推进"));
    assert!(edit_c3.contains("data-cancel-edit-turn=\"live-seq-12\""));
    assert!(edit_c3.contains("data-submit-edit-turn=\"live-seq-12\""));
    assert!(edit_c3.contains(">取消<") && edit_c3.contains(">发送<"));

    // 4. Cancel Edit: exits edit card with no rerun effect.
    let cancel_res = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "message_interact", "event": "cancel_edit", "turn_id": "live-seq-12", "text": "" }
    }));
    let cancel_effs = cancel_res["payload"]["httpEffects"].as_array().cloned().unwrap_or_default();
    assert!(
        cancel_effs.iter().all(|e| !e["tag"].as_str().unwrap_or("").contains("session_rerun")),
        "cancel_edit must not emit session_rerun"
    );
    assert!(!render_surface("c3").contains("v2-msg-edit-card"));

    // 5. Submit Edit: updates prompt optimistically and emits op:agent.session_rerun.
    call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "message_interact", "event": "enter_edit", "turn_id": "live-seq-12", "text": "" }
    }));
    let sub_res = call(json!({
        "cmd": "dispatch_action",
        "action": { "act": "message_interact", "event": "submit_edit", "turn_id": "live-seq-12", "text": "改为按标准方式推进" }
    }));
    let eff = sub_res["payload"]["httpEffects"]
        .as_array()
        .expect("httpEffects")
        .iter()
        .find(|e| e["tag"].as_str().unwrap_or("").starts_with("op:agent.session_rerun:"))
        .expect("submit_edit must emit op:agent.session_rerun");
    let body: Value = serde_json::from_str(eff["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(body["seq"], 12);
    assert_eq!(body["input"], "改为按标准方式推进");

    let after_c3 = render_surface("c3");
    assert!(!after_c3.contains("v2-msg-edit-card"));
    assert!(after_c3.contains("改为按标准方式推进"));

    // 6. Legacy `隐式 Agent` / `隐式编排` renamed to `后台编排` in C2 & C7.
    ingest_http(
        "tasks",
        json!({
            "tasks": [{
                "taskId": "task-imp-live",
                "title": "后台子任务",
                "directive": "run",
                "projectId": "proj-ha",
                "agentKey": "proj-ha:implicit",
                "ownerEpoch": 1,
                "status": "running",
                "createdAt": "2026-12-22T03:20:00Z",
                "updatedAt": "2026-12-22T03:20:00Z"
            }]
        }),
    );
    let c2 = render_surface("c2");
    assert!(c2.contains("后台编排"), "C2 sidebar must display 后台编排");
    assert!(!c2.contains("隐式 Agent"), "C2 must not display legacy 隐式 Agent");
    assert!(!c2.contains("隐式编排"), "C2 must not display legacy 隐式编排");

    call(json!({ "cmd": "dispatch_action", "action": { "act": "set_settings_layer", "layer": "remote_server_and_providers" } }));
    call(json!({ "cmd": "dispatch_action", "action": { "act": "set_server_settings_tab", "tab": "providers" } }));
    let c7 = render_surface("c7");
    assert!(c7.contains("后台编排"), "C7 provider routing must display 后台编排");
    assert!(!c7.contains("隐式编排"), "C7 must not display legacy 隐式编排");
}

#[test]
fn v2_ask_user_and_inline_approvals_always_render_custom_free_text_input() {
    call(json!({ "cmd": "boot", "viewport_width_px": 1280, "live_sync": true }));
    ingest_http(
        "workspaces",
        json!({
            "workspaces": [{
                "id": "ws-ha",
                "name": "humanagent",
                "cwd": "/Volumes/extension/code/humanagent",
                "projects": [{
                    "id": "proj-ha",
                    "name": "humanagent",
                    "agents": [
                        { "key": "proj-ha:explicit", "role": "explicit", "name": "交互 Agent" }
                    ]
                }]
            }]
        }),
    );
    call(json!({ "cmd": "dispatch_action", "action": { "act": "select_project", "project_id": "proj-ha" } }));
    ingest_http(
        "chat:proj-ha:explicit",
        json!({
            "agentKey": "proj-ha:explicit",
            "sessionId": "main",
            "messages": [
                { "seq": 1, "ts": "2026-12-22T03:22:00Z", "data": { "role": "user", "content": "方案选型" } },
                { "seq": 2, "ts": "2026-12-22T03:22:30Z", "data": { "role": "assistant", "content": "请确认方案。" } }
            ],
            "tasks": [
                {
                    "taskId": "task-ask-opts",
                    "title": "选择构建策略",
                    "directive": "choose",
                    "projectId": "proj-ha",
                    "agentKey": "proj-ha:explicit",
                    "ownerEpoch": 1,
                    "status": "waiting",
                    "requiresHuman": true,
                    "waitingQuestion": "选择哪一种构建策略？",
                    "pendingAsk": {
                        "question": "选择哪一种构建策略？",
                        "options": ["方案 A", "自定义方案"]
                    },
                    "createdAt": "2026-12-22T03:22:30Z",
                    "updatedAt": "2026-12-22T03:22:30Z"
                }
            ]
        }),
    );

    let c3 = render_surface("c3");
    assert!(c3.contains("data-ask-custom-input=\"task-task-ask-opts\""), "ask_user card must render custom input");
    assert!(c3.contains("data-ask-custom-submit=\"task-task-ask-opts\""), "ask_user card must render custom submit button");

    // Submit custom free-text response directly.
    let res = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "resolve_ask_user",
            "turn_id": "task-task-ask-opts",
            "chosen_option": "我自己的方案"
        }
    }));
    let eff = res["payload"]["httpEffects"]
        .as_array()
        .expect("httpEffects")
        .iter()
        .find(|e| e["tag"] == "op:task.approve:task-ask-opts")
        .expect("resolve_ask_user must emit op:task.approve");
    let body: Value = serde_json::from_str(eff["request"]["bodyJson"].as_str().unwrap()).unwrap();
    assert_eq!(body["note"], "我自己的方案");

    let resolved_c3 = render_surface("c3");
    assert!(resolved_c3.contains("我自己的方案"), "resolved ask_user card must show custom answer");

    // Empty-options pendingAsk + inline approval card also render custom input.
    ingest_http(
        "chat:proj-ha:explicit",
        json!({
            "agentKey": "proj-ha:explicit",
            "sessionId": "main",
            "messages": [
                { "seq": 1, "ts": "2026-12-22T03:24:00Z", "data": { "role": "user", "content": "发布检查" } }
            ],
            "tasks": [
                {
                    "taskId": "task-approval-1",
                    "title": "确认发布范围",
                    "directive": "approve",
                    "projectId": "proj-ha",
                    "agentKey": "proj-ha:explicit",
                    "ownerEpoch": 1,
                    "status": "waiting",
                    "requiresHuman": true,
                    "waitingReason": "awaiting_human_approval",
                    "waitingQuestion": "请输入允许发布的模块列表",
                    "pendingAsk": { "question": "请输入允许发布的模块列表", "options": [] },
                    "createdAt": "2026-12-22T03:24:00Z",
                    "updatedAt": "2026-12-22T03:24:00Z"
                }
            ]
        }),
    );
    let c3_empty = render_surface("c3");
    assert!(c3_empty.contains("data-ask-custom-input=\"task-task-approval-1\""), "empty-options ask_user must render custom input");
    if c3_empty.contains("data-inline-approval-task=\"task-approval-1\"") {
        assert!(c3_empty.contains("data-approval-custom-input=\"task-approval-1\""), "inline approval card must render custom input");
        assert!(c3_empty.contains("data-approval-custom-submit=\"task-approval-1\""), "inline approval card must render custom submit button");
    }
}
