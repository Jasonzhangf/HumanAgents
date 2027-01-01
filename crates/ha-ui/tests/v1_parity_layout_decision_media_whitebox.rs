use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};

fn assert_monochrome_no_blue_hex(html: &str) {
    let lower = html.to_ascii_lowercase();
    for forbidden in [
        "#3b82f6", "#2563eb", "#1d4ed8", "#60a5fa", "#38bdf8", "#0ea5e9", "#334155", "#1e293b",
        "#6366f1", "#4f46e5",
    ] {
        assert!(
            !lower.contains(forbidden),
            "forbidden blue/indigo hex `{forbidden}` found in HTML"
        );
    }
}

fn dispatch(cmd: Value) -> Value {
    let raw = dispatch_ui_command_json(&cmd.to_string());
    serde_json::from_str(&raw).expect("valid WasmUiResponse JSON")
}

fn render_surface_html(surface: &str) -> String {
    let res = dispatch(json!({ "cmd": "render_surface", "surface": surface }));
    assert_eq!(res["ok"], true, "render_surface({surface}) failed: {res}");
    res["payload"]["html"].as_str().unwrap_or("").to_string()
}

#[test]
fn whitebox_human_decision_renders_inline_while_internal_reviewer_escalation_stays_calm() {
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
                    { "key": "proj-alpha:explicit", "role": "explicit", "name": "交互 Agent" },
                    { "key": "proj-alpha:reviewer", "role": "reviewer", "name": "独立 Reviewer" }
                ]
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": snapshot.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "select_project",
            "project_id": "proj-alpha"
        }
    }));

    let runtime_payload = json!({
        "tasks": [
            {
                "taskId": "task-human-ask",
                "projectId": "proj-alpha",
                "agentKey": "proj-alpha:explicit",
                "title": "确认两阶段消融边界",
                "status": "waiting",
                "stage": "in_progress",
                "workspaceCwd": "/Volumes/extension/code/humanagent",
                "waitingQuestion": "[需求规格与开工确认] 请确认执行阶段，详见 `docs/plan/ablation.md`",
                "pendingAsk": {
                    "question": "[需求规格与开工确认] 请确认执行阶段，详见 `docs/plan/ablation.md`",
                    "multiSelect": true,
                    "askedBy": "proj-alpha:explicit",
                    "options": [
                        { "label": "2A：消融看门狗抢救逻辑" },
                        { "label": "2B：十域二合一" }
                    ]
                }
            },
            {
                "taskId": "task-human-perm",
                "projectId": "proj-alpha",
                "agentKey": "proj-alpha:worker-1",
                "subagentRole": "worker",
                "title": "更新生产环境配置",
                "status": "blocked",
                "stage": "in_progress",
                "workspaceCwd": "/Volumes/extension/code/humanagent",
                "pendingApproval": {
                    "approvalId": "ap-perm-1",
                    "kind": "permission",
                    "reason": "申请写入配置 `config/prod.toml`",
                    "requestedBy": "proj-alpha:worker-1",
                    "originInitiator": "proj-alpha:explicit",
                    "currentApprover": "human",
                    "escalationChain": ["proj-alpha:explicit", "human"],
                    "requiresHuman": true,
                    "createdAt": "2026-12-23T10:30:00Z"
                }
            },
            {
                "taskId": "task-256decd8",
                "projectId": "proj-alpha",
                "agentKey": "proj-alpha:reviewer",
                "subagentRole": "reviewer",
                "title": "豆包本轮真实识别及来源失败统一独立终审",
                "status": "waiting",
                "stage": "in_progress",
                "progressNote": "向交互方发起请示",
                "pendingApproval": {
                    "approvalId": "ap-internal-relay",
                    "kind": "feedback",
                    "reason": "请交互方核对空态帧来源",
                    "requestedBy": "proj-alpha:reviewer",
                    "originInitiator": "proj-alpha:explicit",
                    "currentApprover": "proj-alpha:explicit",
                    "escalationChain": ["proj-alpha:explicit"],
                    "requiresHuman": false,
                    "createdAt": "2026-12-23T10:31:00Z"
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

    // Even before `/api/approvals/inbox` returns, active human decisions must be synthesized
    // from live TaskSnapshots so the user never sees a stuck stream without a decision UI.
    let c3 = render_surface_html("c3");
    assert!(
        c3.contains("id=\"ha-inline-scene-approvals\""),
        "expected inline decision container in c3, got: {c3}"
    );
    assert!(
        c3.contains("task-human-ask")
            && c3.contains("需求规格与开工确认")
            && c3.contains("2A：消融看门狗抢救逻辑")
            && c3.contains("2B：十域二合一")
            && c3.contains("docs/plan/ablation.md"),
        "expected pendingAsk multi-select decision card + doc preview chip in c3"
    );
    assert!(
        c3.contains("task-human-perm")
            && c3.contains("申请写入配置")
            && c3.contains("config/prod.toml")
            && c3.contains("独立审计"),
        "expected pendingApproval permission decision card + audit button in c3"
    );

    // Internal Reviewer -> Explicit escalation (`requiresHuman: false`) is a calm internal
    // handoff: it must NOT show red "异常 · 未处理", pollute human approvals, or surface as a
    // top-level actionable card in the interactive stream.
    assert!(
        !c3.contains("异常 · 未处理"),
        "internal reviewer escalation must NOT render false red '异常 · 未处理': {c3}"
    );
    assert!(
        !c3.contains("task-256decd8") && !c3.contains("data-inline-approval-task=\"task-256decd8\""),
        "internal reviewer escalation must stay out of human decision cards: {c3}"
    );

    // Triggering independent Reviewer audit dispatches `task.approval_audit`.
    let audit_res = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "backend_op",
            "resource": "task",
            "target_id": "task-human-perm",
            "op": "approval_audit"
        }
    }));
    let http_effects = audit_res["payload"]["httpEffects"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        http_effects.iter().any(|ef| {
            ef["request"]["url"]
                .as_str()
                .is_some_and(|u| u.contains("api/op/task/task-human-perm"))
                && ef["request"]["bodyJson"]
                    .as_str()
                    .is_some_and(|b| b.contains("\"op\":\"approval_audit\""))
        }),
        "expected POST api/op/task/task-human-perm with approval_audit, got: {http_effects:?}"
    );

    // Hydrating `/api/approvals/inbox` with auditAdvice enriches the inline decision card.
    let inbox_payload = json!({
        "items": [
            {
                "taskId": "task-human-perm",
                "projectId": "proj-alpha",
                "agentKey": "proj-alpha:worker-1",
                "title": "更新生产环境配置",
                "kind": "permission",
                "reason": "申请写入配置 `config/prod.toml`",
                "workspaceCwd": "/Volumes/extension/code/humanagent",
                "auditAdvice": {
                    "status": "done",
                    "verdict": "reject",
                    "advice": "未检测到 prod.toml 备份快照，建议先生成备份后再放行。"
                }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "approvals",
            "status_code": 200,
            "content_type": "application/json",
            "body": inbox_payload.to_string()
        }
    }));
    let c3_audited = render_surface_html("c3");
    assert!(
        c3_audited.contains("独立审计建议")
            && c3_audited.contains("未检测到 prod.toml 备份快照"),
        "expected auditAdvice block rendered inside inline decision card"
    );
    assert_monochrome_no_blue_hex(&c3_audited);
}

#[test]
fn whitebox_v1_image_document_gfm_and_monochrome_mermaid_rendering() {
    dispatch(json!({
        "cmd": "boot",
        "viewport_width_px": 1440,
        "live_sync": true
    }));

    let assistant_md = r#"## 消融对比总表

> 核心原则：不做启发式抢救，保证状态图路径不死锁。

1. 第一阶段：清理抢救分支
2. 第二阶段：推齐 V1/V2 能力

| 阶段 | 代码变化 | 状态 |
| --- | --- | --- |
| 2A | -7.8k | *已完成* |
| 2B | ~~旧冗余~~ -40k | **进行中** |

内联文档引用：`docs/plan/ablation.md`

![实测截图](/Volumes/extension/captures/frame 01.png)

[查看完整方案](/Volumes/extension/docs/v2-parity.md)

[查看交互原型](/Volumes/extension/docs/prototype.html)

```mermaid
flowchart TD
  A[用户发起指令] --> B[Explicit 拆解]
  B --> C[Reviewer 独立终审]
```
"#;

    let chat_payload = json!({
        "sessionId": "main",
        "messages": [
            {
                "seq": 11,
                "ts": "2026-12-23T10:31:00Z",
                "data": {
                    "role": "user",
                    "content": "你看这个交互截图并整理方案",
                    "images": ["/Volumes/extension/screenshots/bug-v2.png"]
                }
            },
            {
                "seq": 12,
                "ts": "2026-12-23T10:31:05Z",
                "data": {
                    "role": "assistant",
                    "content": assistant_md,
                    "images": ["/Volumes/extension/screenshots/fixed-v2.png"]
                }
            }
        ]
    });
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat:global:ceo",
            "status_code": 200,
            "content_type": "application/json",
            "body": chat_payload.to_string()
        }
    }));

    let c3 = render_surface_html("c3");
    assert_monochrome_no_blue_hex(&c3);
    assert!(
        c3.contains("<blockquote") && c3.contains("不做启发式抢救"),
        "expected blockquote rendering: {c3}"
    );
    assert!(
        c3.contains("<ol") && c3.contains("第一阶段：清理抢救分支"),
        "expected ordered list rendering: {c3}"
    );
    assert!(
        c3.contains("<table class=\"hairline-table\"")
            && c3.contains("<thead>")
            && c3.contains("-7.8k")
            && c3.contains("<em>已完成</em>")
            && c3.contains("<del>旧冗余</del>"),
        "expected GFM pipe table + italic + strikethrough rendering: {c3}"
    );
    assert!(
        c3.contains("data-open-doc-path=\"docs/plan/ablation.md\""),
        "expected inline backtick file path chip: {c3}"
    );
    assert!(
        c3.contains("/api/query/fs/raw?path=/Volumes/extension/captures/frame%2001.png")
            && c3.contains("data-lightbox-src="),
        "expected local markdown image rewritten to /api/query/fs/raw with lightbox trigger: {c3}"
    );
    assert!(
        c3.contains("data-inline-md-toggle=\"/Volumes/extension/docs/v2-parity.md\""),
        "expected standalone .md deliverable card with in-page expand button: {c3}"
    );
    assert!(
        c3.contains("data-html-deliverable=\"/Volumes/extension/docs/prototype.html\""),
        "expected standalone .html deliverable card with preview/open actions: {c3}"
    );
    assert!(
        c3.contains("<svg")
            && c3.contains("ha-mermaid-svg")
            && c3.contains("用户发起指令")
            && c3.contains("Reviewer 独立终审"),
        "expected pure-Rust monochrome Mermaid SVG diagram: {c3}"
    );
    assert!(
        c3.contains("/api/query/fs/raw?path=/Volumes/extension/screenshots/bug-v2.png")
            && c3.contains("/api/query/fs/raw?path=/Volumes/extension/screenshots/fixed-v2.png"),
        "expected both user and assistant attached images rendered in c3: {c3}"
    );
}

#[test]
fn blackbox_v1_aligned_menus_center_stage_tabs_and_composer_quick_buttons() {
    let boot = dispatch(json!({ "cmd": "boot", "viewport_width_px": 1440 }));
    assert_eq!(boot["ok"], true);
    assert_eq!(
        boot["payload"]["projection"]["rightDrawerDocked"], false,
        "desktop V2 must default to clean 2-column layout without permanent right junk drawer"
    );

    let shell = boot["payload"]["shellHtml"].as_str().unwrap_or("");
    assert_monochrome_no_blue_hex(shell);
    assert!(
        shell.contains("id=\"btn-tr-session-identity\"")
            && !shell.contains("id=\"btn-tr-ceo\"")
            && !shell.contains("data-route=\"nav.home_ceo\""),
        "top bar must show current session identity instead of a global CEO shortcut: {shell}"
    );

    // 1. Left Sidebar is Sessions-only: pinned CEO row and projects with flat session rows.
    let c2 = render_surface_html("c2");
    assert!(
        c2.contains("ha-sessions-sidebar")
            && c2.contains("Sessions")
            && c2.contains("sb-ceo-pin")
            && c2.contains("CEO")
            && c2.contains(r#"data-select-project="global""#)
            && !c2.contains(">GLOBAL<")
            && !c2.contains("+ Workspace"),
        "left sidebar lists pinned CEO and sessions without the old global/workspace tree: {c2}"
    );
    assert!(
        c2.matches("class=\"space-foot").count() <= 1,
        "left sidebar must not waste bottom-left area with duplicate stacked footers: {c2}"
    );
    let snap = json!({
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
                    }
                ]
            }
        ]
    });
    let snap_out = dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": snap.to_string()
        }
    }));
    assert_eq!(snap_out["ok"], true);
    let c2_with_proj = render_surface_html("c2");
    assert!(
        c2_with_proj.contains(r#"data-select-project="proj-alpha""#)
            && c2_with_proj.contains(r#"data-toggle-fold="space_proj:proj-alpha""#),
        "left sidebar must render project selection and fold controls once hydrated: {c2_with_proj}"
    );

    // 2. Top Toolbar: Session and Board live inside the single-row scope menu popover.
    let scope_open = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_scope_menu" },
        "include_shell_html": true
    }));
    let scope_shell = scope_open["payload"]["shellHtml"].as_str().unwrap_or("");
    for tab_label in ["Session", "Board"] {
        assert!(
            scope_shell.contains(tab_label),
            "expected scope menu popover to expose '{tab_label}', got shell: {scope_shell}"
        );
    }
    for removed_label in [">Overview<", ">Graph<", ">Design<", ">Bugs<", ">History<", ">Stats<", ">Access<", "切回 V1", "data-switch-ui-v1"] {
        assert!(
            !scope_shell.contains(removed_label),
            "top navigation toolbar must not expose removed project tab '{removed_label}': {scope_shell}"
        );
    }
    let scope_closed = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_scope_menu" }
    }));
    assert_eq!(scope_closed["ok"], true);

    // 3. Composer Quick-Button Redistribution: unified + slot, model picker, context ring, and send directly on bottom bar.
    let c4 = render_surface_html("c4");
    assert!(
        !c4.contains("class=\"bottom-origin-dock\""),
        "composer must remove wasteful bottom-origin-dock: {c4}"
    );
    for expected_attr in [
        "id=\"btn-composer-plus\"",
        "data-open-drawer=\"model_picker\"",
        "data-open-drawer=\"context\"",
        "id=\"ha-composer-send\"",
    ] {
        assert!(
            c4.contains(expected_attr),
            "expected composer bottom quick toolbar to directly expose `{expected_attr}`, got: {c4}"
        );
    }
    assert!(
        !c4.contains("data-bridge-pick=\"toggle_voice\""),
        "unimplemented voice button must not render in composer: {c4}"
    );
    let plus_open = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_composer_plus" },
        "include_shell_html": true
    }));
    let plus_shell = plus_open["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        plus_shell.contains("id=\"ha-composer-plus-pop\"")
            && plus_shell.contains("data-bridge-pick=\"pick_photo\"")
            && plus_shell.contains("data-open-drawer=\"mcp_picker\""),
        "expected composer + popover to expose photo upload and MCP picker, got: {plus_shell}"
    );
    let plus_closed = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_composer_plus" }
    }));
    assert_eq!(plus_closed["ok"], true);
    let advanced = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "toggle_fold", "fold_key": "composer_more" },
        "include_shell_html": true
    }));
    let advanced_shell = advanced["payload"]["shellHtml"].as_str().unwrap_or("");
    for expected_attr in [
        "data-open-drawer=\"mcp_picker\"",
        "data-ui-act=\"toggle-turbo\"",
        "set_busy_input_mode",
    ] {
        assert!(
            advanced_shell.contains(expected_attr),
            "expected composer advanced panel to expose `{expected_attr}`, got: {advanced_shell}"
        );
    }
    assert!(
        !advanced_shell.contains("data-ui-act=\"open-paths-modal\""),
        "Turbo mode must keep the directory whitelist entry hidden: {advanced_shell}"
    );

    // 4. Center-Stage View Switching (`open_panel("board")` renders Board full-width in main center stage).
    let board = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "board" },
        "include_shell_html": true
    }));
    assert_eq!(board["ok"], true);
    assert_eq!(
        board["payload"]["projection"]["rightDrawerDocked"], false,
        "switching to Board tab must render in main center stage rather than opening right side drawer"
    );
    let board_shell = board["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        board_shell.contains("data-center-stage-tab=\"board\""),
        "expected Board route to mount the Board view: {board_shell}"
    );
    let c6 = render_surface_html("c6");
    assert!(!c6.is_empty());

    // Returning to `Session` restores the session stream & composer in center stage.
    let sess = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "session" },
        "include_shell_html": true
    }));
    assert_eq!(sess["ok"], true);
    assert!(
        sess["payload"]["shellHtml"]
            .as_str()
            .unwrap_or("")
            .contains("id=\"ha-composer-dock\""),
        "returning to Session tab must restore session stream and composer dock"
    );
}

fn setup_local_project_scope() {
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
                        "name": "novelmobile",
                        "cwd": "/Volumes/extension/code/humanagent",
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
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": snapshot.to_string()
        }
    }));
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "select_project", "project_id": "proj-alpha" }
    }));
}

#[test]
fn whitebox_v2_removes_duplicate_panel_tabs_and_session_conn_info() {
    setup_local_project_scope();

    // 1. Board center stage must no longer render the duplicated sub-tab pill strip.
    let board = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "board" },
        "include_shell_html": true
    }));
    assert_eq!(board["ok"], true);
    let board_shell = board["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        !board_shell.contains("class=\"pill-tabs\""),
        "center-stage Board panel must not duplicate top view tabs with pill tab strip: {board_shell}"
    );
    assert!(
        !board_shell.contains("Board 五泳道") && !board_shell.contains("Graph 拓扑"),
        "duplicated panel label strip must be gone from Board center stage: {board_shell}"
    );

    // 2. Session stream must not render remote connection / daemon endpoint details on auth failure.
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "chat",
            "status_code": 401,
            "content_type": "application/json",
            "body": "{\"error\":\"unauthorized\"}"
        }
    }));
    let session_html = render_surface_html("c1");
    for forbidden in [
        "连接线路与守护进程地址",
        "ha.daemonBaseUrl",
        "auth-self-heal-inline",
        "Tailscale",
    ] {
        assert!(
            !session_html.contains(forbidden),
            "session stream must not expose connection/daemon endpoint info `{forbidden}`: {session_html}"
        );
    }
}

#[test]
fn blackbox_v2_local_project_hides_workspace_category() {
    setup_local_project_scope();

    let inbox = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "inbox" },
        "include_shell_html": true
    }));
    assert_eq!(inbox["ok"], true);
    let inbox_shell = inbox["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        !inbox_shell.contains(">Workspaces<") && !inbox_shell.contains(">Access<"),
        "local project top tabs must not expose Workspaces or Access: {inbox_shell}"
    );
    assert!(
        !inbox_shell.contains("注册新工作空间")
            && !inbox_shell.contains("已注册工作空间管理")
            && !inbox_shell.contains("POST /api/op/workspace/new"),
        "local project Access panel must hide workspace registration/management sections: {inbox_shell}"
    );
    assert!(
        inbox_shell.contains("ha-sessions-sidebar") && !inbox_shell.contains("+ Workspace"),
        "Sessions sidebar must not expose workspace management entries: {inbox_shell}"
    );

    // Explicit + Workspace entry still opens global workspace management even from a local project.
    let workspaces = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "workspaces" },
        "include_shell_html": true
    }));
    assert_eq!(workspaces["ok"], true);
    let ws_html = workspaces["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        ws_html.contains("ws-dir-list")
            && ws_html.contains(r#"id="input-ws-cwd""#)
            && !ws_html.contains("已注册工作空间管理"),
        "explicit + Workspace admin entry must render directory picker without redundant workspace list: {ws_html}"
    );

    // Remote node monitor is a first-class Nodes panel, not mixed into Usage Stats.
    let nodes = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "nodes" },
        "include_shell_html": true
    }));
    assert_eq!(nodes["ok"], true);
    let nodes_html = nodes["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        nodes_html.contains("网络节点控制中心") && nodes_html.contains("低功耗静默节流模式"),
        "sidebar remote monitor entry must open dedicated Nodes panel: {nodes_html}"
    );
    assert!(
        !nodes_html.contains("今日 Token 用量与缓存统计"),
        "Nodes panel must not duplicate Usage Stats content: {nodes_html}"
    );
    let stats = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "stats" },
        "include_shell_html": true
    }));
    let stats_html = stats["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        stats_html.contains("立即执行全部 Provider 实时探活")
            && !stats_html.contains("跨机节点算力")
            && !stats_html.contains("低功耗静默节流模式"),
        "Stats panel must keep usage/provider probe without merging node monitor: {stats_html}"
    );
}

#[test]
fn blackbox_v2_top_bar_exposes_ota_restart_button_when_staged() {
    let boot = dispatch(json!({
        "cmd": "boot",
        "viewport_width_px": 392,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);
    dispatch(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "ota_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": "{\"currentVersion\":\"0.1.0-running\",\"pendingUpdateReady\":true,\"pendingRelease\":{\"version\":\"0.1.0-staged\",\"releaseId\":\"rel-staged\"}}"
        }
    }));
    let rendered = dispatch(json!({
        "cmd": "dispatch_action",
        "action": { "act": "open_panel", "panel_tab": "session" },
        "include_shell_html": true
    }));
    assert_eq!(rendered["ok"], true);
    let shell = rendered["payload"]["shellHtml"].as_str().unwrap_or("");
    assert!(
        shell.contains(r#"id="ha-ota-restart-btn""#)
            && shell.contains(r#"data-remote-flag="apply_ota""#)
            && shell.contains("重启更新 →")
            && shell.contains("0.1.0-staged"),
        "top bar must expose OTA restart button with staged version when pending update is ready: {shell}"
    );
}
