use ha_ui::dispatch_ui_command_json;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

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

fn strip_html_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn extract_attr_values(html: &str, attr: &str) -> Vec<String> {
    let needle = format!(r#"{attr}=""#);
    let mut values = Vec::new();
    let mut rest = html;
    while let Some(idx) = rest.find(&needle) {
        let after = &rest[idx + needle.len()..];
        if let Some(end) = after.find('"') {
            values.push(after[..end].to_string());
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    values
}

fn hydrate_hierarchy_fixture(viewport_width_px: u32) -> Value {
    let boot = call(json!({
        "cmd": "boot",
        "viewport_width_px": viewport_width_px,
        "live_sync": true
    }));
    assert_eq!(boot["ok"], true);

    let workspaces_body = json!({
        "globalProjects": [
            {
                "id": "global",
                "name": "全局总控",
                "agents": [
                    { "key": "global:ceo", "role": "ceo", "name": "CEO" }
                ]
            }
        ],
        "workspaces": [
            {
                "id": "ws-ha",
                "name": "HumanAgent WS",
                "machineId": "local",
                "cwd": "/srv/secret/humanagent",
                "projects": [
                    {
                        "id": "humanagent",
                        "name": "HumanAgent",
                        "cwd": "/srv/secret/humanagent",
                        "agents": [
                            { "key": "humanagent:explicit", "role": "explicit", "name": "交互 Agent" },
                            { "key": "humanagent:tech_master", "role": "tech_master", "name": "技术大师" }
                        ]
                    }
                ]
            },
            {
                "id": "ws-rn",
                "name": "router-network WS",
                "machineId": "local",
                "cwd": "/srv/secret/router-network",
                "projects": [
                    {
                        "id": "proj-43ed7fd5",
                        "name": "router-network",
                        "cwd": "/srv/secret/router-network",
                        "agents": [
                            { "key": "proj-43ed7fd5:explicit", "role": "explicit", "name": "交互 Agent" },
                            { "key": "proj-43ed7fd5:tech_master", "role": "tech_master", "name": "技术大师" },
                            { "key": "proj-43ed7fd5:implicit", "role": "implicit", "name": "隐式编排" }
                        ]
                    }
                ]
            },
            {
                "id": "ws-zterm",
                "name": "ZTerm WS",
                "machineId": "local",
                "cwd": "/srv/secret/zterm",
                "projects": [
                    {
                        "id": "zterm",
                        "name": "ZTerm",
                        "cwd": "/srv/secret/zterm",
                        "agents": [
                            { "key": "zterm:explicit", "role": "explicit", "name": "交互 Agent" }
                        ]
                    }
                ]
            }
        ]
    });

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "ingest_http_response",
            "tag": "workspaces",
            "status_code": 200,
            "content_type": "application/json",
            "body": workspaces_body.to_string()
        }
    }));

    let runtime_body = json!({
        "tasksVersion": 42,
        "tasks": [
            {
                "taskId": "ha-ask-alert",
                "title": "确认 UI V2 黑白灰层级方案",
                "status": "waiting",
                "waitingQuestion": "是否确认方案？",
                "projectId": "humanagent",
                "agentKey": "humanagent:explicit",
                "turnCount": 4
            },
            {
                "taskId": "rn-root-live",
                "title": "修复 omniai 路由 403 抖动",
                "status": "running",
                "projectId": "proj-43ed7fd5",
                "agentKey": "proj-43ed7fd5:implicit",
                "turnCount": 7
            },
            {
                "taskId": "rn-worker-live",
                "parentTaskId": "rn-root-live",
                "subagentRole": "worker",
                "title": "更新香港节点映射",
                "status": "running",
                "projectId": "proj-43ed7fd5",
                "agentKey": "proj-43ed7fd5:implicit",
                "turnCount": 3
            },
            {
                "taskId": "rn-rev-wait",
                "parentTaskId": "rn-root-live",
                "subagentRole": "reviewer",
                "title": "等待独立审查签发",
                "status": "queued",
                "projectId": "proj-43ed7fd5",
                "agentKey": "proj-43ed7fd5:implicit",
                "turnCount": 0
            },
            {
                "taskId": "rn-hist-root",
                "title": "安装 sculta-3d 并落地配套 Skill",
                "status": "succeeded",
                "projectId": "proj-43ed7fd5",
                "agentKey": "proj-43ed7fd5:implicit",
                "turnCount": 3
            },
            {
                "taskId": "rn-hist-child",
                "parentTaskId": "rn-hist-root",
                "subagentRole": "worker",
                "title": "执行安装自检",
                "status": "succeeded",
                "projectId": "proj-43ed7fd5",
                "agentKey": "proj-43ed7fd5:implicit",
                "turnCount": 2
            }
        ]
    });

    call(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "ingest_http_response",
            "tag": "runtime_status",
            "status_code": 200,
            "content_type": "application/json",
            "body": runtime_body.to_string()
        }
    }))
}

#[test]
fn hierarchy_styles_css_defines_monochrome_tree_classes_without_blue_tokens() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let styles_path = manifest_dir.join("../../docs/ui/v2/styles.css");
    let css = fs::read_to_string(&styles_path).expect("read docs/ui/v2/styles.css");

    for required in [
        ".tree-branch",
        ".edge-live",
        ".edge-wait",
        ".edge-alert",
        ".edge-done",
        ".hist-item",
        ".role-strip",
        ".live-strip",
        "prefers-reduced-motion: reduce",
    ] {
        assert!(
            css.contains(required),
            "docs/ui/v2/styles.css must define {required}"
        );
    }

    let css_lower = css.to_ascii_lowercase();
    for forbidden in [
        "#3b82f6", "#60a5fa", "#2563eb", "#1d4ed8", "#1e3a8a", "#1e40af", "#0f172a", "#1e293b",
        "#334155", "#0284c7", "#0ea5e9",
    ] {
        assert!(
            !css_lower.contains(forbidden),
            "docs/ui/v2/styles.css must not contain forbidden blue token {forbidden}"
        );
    }
}

#[test]
fn hierarchy_surface1_ceo_home_prioritizes_alert_before_live_folds_idle_and_sanitizes() {
    let hydrated = hydrate_hierarchy_fixture(1280);
    let shell_html = hydrated["payload"]["shellHtml"].as_str().unwrap_or("");
    let c3_html = render_surface("c3");

    assert!(c3_html.contains("HumanAgent"), "CEO Home must show HumanAgent");
    assert!(
        c3_html.contains("router-network"),
        "CEO Home must show router-network"
    );
    assert!(
        c3_html.contains("项目实时态势"),
        "CEO Home must render 项目实时态势 heading"
    );

    let pos_alert = c3_html
        .find("HumanAgent")
        .expect("HumanAgent position in c3");
    let pos_live = c3_html
        .find("router-network")
        .expect("router-network position in c3");
    assert!(
        pos_alert < pos_live,
        "Attention project (HumanAgent) must appear BEFORE live project (router-network)"
    );

    assert!(
        c3_html.contains("空闲项目") && c3_html.contains(r#"data-toggle-fold="ceo_idle_projects""#),
        "Idle project (ZTerm) must be folded inside 空闲项目 with data-toggle-fold=\"ceo_idle_projects\""
    );
    assert!(
        !c3_html.contains("ZTerm") || c3_html.find("ceo_idle_projects").unwrap() < c3_html.find("ZTerm").unwrap(),
        "ZTerm must remain folded under ceo_idle_projects"
    );

    for cls in ["tree-branch", "edge-live", "edge-wait", "edge-alert"] {
        assert!(
            c3_html.contains(cls),
            "CEO Home active tree must render monochrome class {cls}"
        );
    }

    let c3_text = strip_html_tags(&c3_html);
    let shell_text = strip_html_tags(shell_html);
    assert!(
        !c3_text.contains("proj-43ed7fd5"),
        "CEO Home c3 visible text must not leak proj-43ed7fd5"
    );
    assert!(
        !shell_text.contains("proj-43ed7fd5"),
        "CEO Home shellHtml visible text must not leak proj-43ed7fd5"
    );

    for leaked in [
        "(global:ceo)",
        "[Agent]",
        "Turn #",
        "/srv/secret/",
        "安装 sculta-3d 并落地配套 Skill",
    ] {
        assert!(
            !c3_html.contains(leaked),
            "CEO Home c3 must not leak {leaked}"
        );
        assert!(
            !shell_html.contains(leaked),
            "CEO Home shellHtml must not leak {leaked}"
        );
    }
}

#[test]
fn hierarchy_surface2_space_index_renders_collapsible_tree_and_readable_roles() {
    hydrate_hierarchy_fixture(1280);
    let c2_html = render_surface("c2");

    assert!(
        c2_html.contains(r#"data-toggle-fold="space_proj:proj-43ed7fd5""#),
        "Space Index must render collapsible project toggle data-toggle-fold=\"space_proj:proj-43ed7fd5\""
    );
    assert!(
        c2_html.contains("交互 Agent"),
        "Space Index must show readable role 交互 Agent"
    );
    assert!(
        c2_html.contains("技术大师"),
        "Space Index must show readable role 技术大师"
    );
    assert!(
        c2_html.contains("修复 omniai 路由 403 抖动") && c2_html.contains("tree-branch"),
        "Space Index must nest active task tree under live project"
    );
    assert!(
        c2_html.contains(r#"data-goto-panel="history""#),
        "Space Index must include data-goto-panel=\"history\" link"
    );
    assert!(
        !c2_html.contains("当前项目角色会话直达"),
        "Space Index must remove old 当前项目角色会话直达 heading"
    );
    assert!(
        !c2_html.contains("(global:ceo)"),
        "Space Index must not leak (global:ceo)"
    );
    assert!(
        c2_html.contains(r#"data-toggle-fold="space_proj:proj-43ed7fd5" aria-expanded="true""#),
        "Active project space_proj:proj-43ed7fd5 must start expanded (aria-expanded=\"true\")"
    );

    let collapse = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "toggle_fold",
            "fold_key": "space_proj:proj-43ed7fd5"
        }
    }));
    assert_eq!(collapse["ok"], true);
    let c2_collapsed = render_surface("c2");
    assert!(
        c2_collapsed.contains(r#"data-toggle-fold="space_proj:proj-43ed7fd5" aria-expanded="false""#),
        "Toggling active space_proj:proj-43ed7fd5 must collapse it (aria-expanded=\"false\")"
    );
    assert!(
        !c2_collapsed.contains("修复 omniai 路由 403 抖动")
            && !c2_collapsed.contains(r#"data-select-session="proj-43ed7fd5:explicit""#),
        "Collapsed space_proj:proj-43ed7fd5 must hide nested role and task rows"
    );

    let reopen = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "toggle_fold",
            "fold_key": "space_proj:proj-43ed7fd5"
        }
    }));
    assert_eq!(reopen["ok"], true);
    let c2_reopened = render_surface("c2");
    assert!(
        c2_reopened.contains(r#"data-toggle-fold="space_proj:proj-43ed7fd5" aria-expanded="true""#),
        "Toggling collapsed space_proj:proj-43ed7fd5 again must re-expand it (aria-expanded=\"true\")"
    );
    assert!(
        c2_reopened.contains("修复 omniai 路由 403 抖动"),
        "Re-expanded space_proj:proj-43ed7fd5 must restore nested task rows"
    );
}

#[test]
fn hierarchy_surface3_project_session_separates_live_strip_from_history_and_hides_ids() {
    hydrate_hierarchy_fixture(1280);
    let sel = call(json!({
        "cmd": "dispatch_action",
        "include_shell_html": true,
        "action": {
            "act": "select_project",
            "project_id": "proj-43ed7fd5"
        }
    }));
    assert_eq!(sel["ok"], true);
    let shell_html = sel["payload"]["shellHtml"].as_str().unwrap_or("");
    let c3_html = render_surface("c3");
    let c4_html = render_surface("c4");

    assert!(
        c3_html.contains("router-network"),
        "Project Session c3 must display router-network"
    );
    for role in ["交互 Agent", "技术大师", "隐式编排"] {
        assert!(
            c3_html.contains(role) || shell_html.contains(role),
            "Project Session must show readable role label {role}"
        );
    }

    let c3_text = strip_html_tags(&c3_html);
    let shell_text = strip_html_tags(shell_html);
    assert!(
        !c3_text.contains("proj-43ed7fd5:explicit"),
        "Project Session c3 visible text must not leak proj-43ed7fd5:explicit"
    );
    assert!(
        !shell_text.contains("proj-43ed7fd5:explicit"),
        "Project Session shellHtml visible text must not leak proj-43ed7fd5:explicit"
    );

    for leaked in ["(explicit)", "(implicit)", "[Agent]", "Turn #"] {
        assert!(
            !c3_html.contains(leaked),
            "Project Session c3 must not leak {leaked}"
        );
        assert!(
            !shell_html.contains(leaked),
            "Project Session shellHtml must not leak {leaked}"
        );
    }

    assert!(
        c3_html.contains("当前进行中任务树")
            && c3_html.contains(r#"data-toggle-fold="stream_live_strip""#),
        "Project Session must render collapsible 当前进行中任务树 with data-toggle-fold=\"stream_live_strip\""
    );
    assert!(
        c3_html.contains("rn-root-live")
            && c3_html.contains("edge-live")
            && c3_html.contains("edge-wait"),
        "Live strip must render rn-root-live with edge-live and edge-wait"
    );
    assert!(
        !c3_html.contains("安装 sculta-3d 并落地配套 Skill"),
        "Project Session main stream must NOT include completed history tasks"
    );
    assert_eq!(
        c3_html.matches(r#"data-goto-panel="history""#).count(),
        1,
        "Project Session main stream must contain a single data-goto-panel=\"history\" link"
    );
    assert!(
        c3_html.contains("查看任务历史"),
        "Project Session main stream must show 查看任务历史 link"
    );

    assert!(
        c4_html.contains("router-network"),
        "Composer c4 placeholder and scope pill must contain router-network"
    );
    let c4_text = strip_html_tags(&c4_html);
    assert!(
        !c4_text.contains("proj-43ed7fd5"),
        "Composer c4 visible text must NOT leak raw project ID proj-43ed7fd5"
    );
    for ph in extract_attr_values(&c4_html, "placeholder") {
        assert!(
            !ph.contains("proj-43ed7fd5"),
            "Composer c4 placeholder must NOT leak raw project ID proj-43ed7fd5: {ph}"
        );
    }
}

#[test]
fn hierarchy_surface4_history_and_board_collapse_completed_and_keep_rows_clean() {
    hydrate_hierarchy_fixture(1280);
    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "select_project",
            "project_id": "proj-43ed7fd5"
        }
    }));

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "open_panel",
            "panel_tab": "history"
        }
    }));
    let hist_html = render_surface("c6");
    assert!(
        hist_html.contains("hist-item"),
        "History tab must render hist-item rows"
    );
    assert!(
        hist_html.contains("安装 sculta-3d 并落地配套 Skill"),
        "History tab must render completed root task title"
    );
    assert!(
        hist_html.contains(r#"data-toggle-fold="hist_tree:rn-hist-root""#),
        "History tab must render expandable child toggle data-toggle-fold=\"hist_tree:rn-hist-root\""
    );
    assert!(
        !hist_html.contains("拓扑图"),
        "Completed history rows must not repeat 拓扑图 buttons"
    );
    assert!(
        !hist_html.contains("查看 Review 留痕"),
        "Completed history rows must not repeat 查看 Review 留痕 buttons"
    );

    call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "open_panel",
            "panel_tab": "board"
        }
    }));
    let board_html = render_surface("c6");
    assert!(
        board_html.contains("修复 omniai 路由 403 抖动"),
        "Board tab must render active tasks expanded"
    );
    assert!(
        board_html.contains("已完成") && board_html.contains(r#"data-toggle-fold="board_lane:completed""#),
        "Board tab must collapse 已完成 lane via data-toggle-fold=\"board_lane:completed\""
    );
    assert!(
        board_html.contains("已归档") && board_html.contains(r#"data-toggle-fold="board_lane:archived""#),
        "Board tab must collapse 已归档 lane via data-toggle-fold=\"board_lane:archived\""
    );
}

#[test]
fn hierarchy_surface5_task_detail_renders_monochrome_svg_chain_without_raw_ids() {
    hydrate_hierarchy_fixture(1280);
    let drill = call(json!({
        "cmd": "dispatch_action",
        "action": {
            "act": "drill_task",
            "task_id": "rn-root-live"
        }
    }));
    assert_eq!(drill["ok"], true);
    let c3_html = render_surface("c3");

    assert!(
        c3_html.contains("<svg") && c3_html.contains(r#"aria-label="任务执行链路图""#),
        "Task Detail must render inline monochrome SVG execution chain diagram with aria-label=\"任务执行链路图\""
    );
    assert!(
        c3_html.contains("router-network"),
        "Task Detail must render readable project name router-network"
    );
    let c3_text = strip_html_tags(&c3_html);
    assert!(
        !c3_text.contains("proj-43ed7fd5"),
        "Task Detail visible text must not leak raw project ID proj-43ed7fd5"
    );
}
