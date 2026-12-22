//! Whitebox behavioral regression tests for Z3G zero-branch micro-chips.

use super::*;
use crate::icons::{DotSemantic, IconId};
use crate::ops::{
    build_task_tree_nodes, BatchSelection, ClientConnectionState, FoldSet, RemoteAuthIssueKind,
};
use crate::store::ProviderPoolOption;
use ha_types::TaskSnapshot;
use serde_json::json;

const Z3G_TARGETS: &[&str] = &[
    "action_bar_card.rs",
    "batch_triage_list.rs",
    "bento_grid_picker.rs",
    "endpoint_account.rs",
    "mcp_picker.rs",
    "pill_tab_strip.rs",
    "planar_group_list.rs",
    "present_deliverable.rs",
    "provider_model_picker.rs",
    "section_fold.rs",
    "status_semantic.rs",
    "task_action_strip.rs",
    "tool_trace_fold.rs",
];

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");

fn has_circuit_pure_header(src: &str) -> bool {
    src.lines().take(12).any(|line| line.trim() == PURE_HEADER)
}

#[test]
fn z3g_target_files_declare_circuit_pure_headers() {
    for name in Z3G_TARGETS {
        let rel = format!("src/micro_chips/{name}");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(&rel);
        let src = std::fs::read_to_string(&path).map_err(|e| format!("read {rel}: {e}")).unwrap();
        assert!(has_circuit_pure_header(&src), "{rel} must declare the circuit-pure header");
    }
}

#[test]
fn z3g_status_semantic_and_section_fold_preserve_branches() {
    let ok = render_count_pill("2 运行", DotSemantic::Normal);
    assert!(ok.contains("count-pill is-live"));
    assert!(ok.contains("status-dot is-ok"));
    let warn = render_count_pill("2 待审", DotSemantic::Abnormal);
    assert!(warn.contains("count-pill is-warn"));
    assert!(warn.contains("status-dot is-prob"));
    let plain = render_count_pill("0", DotSemantic::None);
    assert_eq!(plain, r#"<span class="count-pill">0</span>"#);

    assert_eq!(
        render_dot_label(DotSemantic::None, "muted", false),
        "<span>muted</span>"
    );
    assert!(render_dot_label(DotSemantic::None, "muted", true).contains("ha-dot-label"));
    assert!(render_icon_whisper_pill(
        IconId::ToolSearch,
        DotSemantic::Normal,
        "搜索",
        Some(("data-go", "1"))
    )
    .contains(r#"data-go="1""#));
    assert!(render_icon_whisper_pill(IconId::ToolSearch, DotSemantic::None, "搜索", None)
        .starts_with(r#"<span class="scope-whisper-pill">"#));

    assert!(render_sec_label("标题", "<b>raw</b>").contains("&lt;b&gt;raw&lt;/b&gt;"));
    assert!(render_sec_label_raw("标题", "<b>raw</b>").contains("<b>raw</b>"));
    assert!(render_sec_label_spaced("标题", "右侧", 8).contains("margin-top:8px;"));
    let folded = render_fold_trigger("k:1", "已完成", true);
    assert!(folded.contains(r#"aria-expanded="true""#));
    assert!(folded.contains("▾ 已完成"));
    assert!(folded.contains("<span>收起</span>"));
    let closed = render_fold_trigger("k:1", "已完成", false);
    assert!(closed.contains(r#"aria-expanded="false""#));
    assert!(closed.contains("▸ 已完成"));
    assert!(closed.contains("<span>展开</span>"));
    assert!(render_empty_group_notice("空").contains("padding:14px;font-size:12.5px"));
    assert!(render_empty_lane_notice("空").contains("padding:10px 14px;font-size:12px"));
    assert!(render_history_footer_link("3 条").contains("查看任务历史"));
}

#[test]
fn z3g_action_bar_and_pill_tabs_preserve_branches() {
    let btn = ChipBtn::bop("设为默认", "provider:set", Some("value"), true);
    let html = render_chip_btn(&btn);
    assert!(html.contains("chip-btn"));
    assert!(html.contains(r#"data-bop="provider:set""#));
    assert!(html.contains(r#"data-bop-arg1="value""#));
    assert!(html.contains("background:#ffffff"));
    let danger = ChipBtn::task_danger("停止", "stop", "task-1");
    assert!(render_chip_btn(&danger).contains("chip-btn is-danger"));

    assert_eq!(render_chip_btn_strip(&[]), "");
    let strip = render_chip_btn_strip(&[btn.clone()]);
    assert!(strip.starts_with(r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">"#));

    let btns = [ChipBtn::attr("打开", "data-x", "1", false)];
    let entity = render_entity_action_card(&EntityCardSpec {
        title: "AGY",
        right_html: "<span>正常</span>",
        subtitle: Some("responses"),
        mono_subtitle: true,
        extra_html: "<i>extra</i>",
        btns: &btns,
    });
    assert!(entity.contains("font-family:var(--font-mono)"));
    assert!(entity.contains("<i>extra</i>"));
    assert!(entity.contains(r#"data-x="1""#));
    let no_sub = render_entity_action_card(&EntityCardSpec {
        title: "AGY",
        right_html: "",
        subtitle: None,
        mono_subtitle: false,
        extra_html: "",
        btns: &[],
    });
    assert!(!no_sub.contains("font-size:12px"));

    let inline = render_inline_input_submit_row(&InlineSubmitRowSpec {
        input_id: "id-1",
        value: "abc",
        placeholder: "输入",
        submit_label: "发送",
        submit_attr: "data-submit",
        submit_val: "v",
        chip_submit: true,
    });
    assert!(inline.contains(r#" value="abc""#));
    assert!(inline.contains(r#"class="chip-btn""#));
    let empty_val = render_inline_input_submit_row(&InlineSubmitRowSpec {
        input_id: "id-1",
        value: "",
        placeholder: "输入",
        submit_label: "发送",
        submit_attr: "data-submit",
        submit_val: "v",
        chip_submit: false,
    });
    assert!(!empty_val.contains(" value="));
    assert!(empty_val.contains(r#"class="mini-pill-action""#));

    let left = TabOption { key: "conn", label: "连接" };
    let right = TabOption { key: "remote", label: "远端" };
    let seg = render_two_tier_switcher("data-tier", left, right, "conn");
    assert!(seg.contains(r#"class="settings-tier-btn is-active" data-tier="conn""#));
    assert!(seg.contains(r#"class="settings-tier-btn" data-tier="remote""#));
    let tabs = [left, right];
    let pill = render_pill_tab_strip("data-tab", &tabs, "remote");
    assert!(pill.contains(r#"class="pill-tab" data-tab="conn""#));
    assert!(pill.contains(r#"class="pill-tab is-active" data-tab="remote""#));
    assert_eq!(render_pill_tab_strip("data-tab", &[], "x"), "");
}

#[test]
fn z3g_lists_triage_trace_and_pickers_preserve_branches() {
    assert_eq!(render_planar_group_box(&[]), "");
    let rows = [
        PlanarGroupRow::static_kv("标题", "右侧", DotSemantic::Normal),
        PlanarGroupRow::interactive(
            Some((IconId::SysGear, DotSemantic::None)),
            "交互行",
            Some("副标题".into()),
            "打开 ›",
            "data-go",
            "panel",
        ),
        PlanarGroupRow {
            leading_icon: None,
            title: "高亮".into(),
            subtitle: Some("   ".into()),
            trailing_text: Some(String::new()),
            trailing_dot: DotSemantic::None,
            action_attr: None,
            highlighted: true,
        },
    ];
    let group = render_planar_group_box(&rows);
    assert!(group.contains("group-box"));
    assert!(group.contains("data-go=\"panel\""));
    assert!(group.contains("background:#242424;"));
    assert!(group.contains("is-static"));
    assert!(group.contains("副标题"));
    let blank_sub = render_planar_group_box(&[PlanarGroupRow {
        leading_icon: None,
        title: "空白副标题".into(),
        subtitle: Some("   ".into()),
        trailing_text: None,
        trailing_dot: DotSemantic::None,
        action_attr: None,
        highlighted: false,
    }]);
    assert!(!blank_sub.contains("font-size:11.5px;color:var(--text-3)"));

    let tile = BentoTileSpec {
        key: "k".into(),
        title: "标题".into(),
        subtitle: "副".into(),
        icon: IconId::SysGear,
        dot: DotSemantic::Normal,
        action_hint: Some("提示".into()),
    };
    assert!(render_bento_grid("data-go", &[tile.clone()]).contains("提示"));
    assert_eq!(render_bento_grid("data-go", &[]), "");
    let mut no_hint = tile.clone();
    no_hint.action_hint = Some(String::new());
    assert!(!render_bento_grid("data-go", &[no_hint]).contains("#7a7a7a"));

    let cfg = BatchTriageConfig {
        domain_key: "bugs",
        empty_ok_message: "所有待审事项已清零",
        primary_submit_label: "批量通过",
        secondary_reject_label: Some("批量驳回"),
        top_n_shortcut_label: Some("选择 Top 5"),
    };
    let mut sel = BatchSelection::new();
    sel.toggle("b1");
    let items = [TriageItemRow {
        id: "b1".into(),
        tag_prefix: "BUG".into(),
        title: "修复分支".into(),
        subtitle: Some("详情".into()),
        right_badge: Some("P0".into()),
        dot: DotSemantic::Abnormal,
    }];
    let empty = render_batch_triage_list(&cfg, &sel, &[]);
    assert!(empty.contains("所有待审事项已清零"));
    let list = render_batch_triage_list(&cfg, &sel, &items);
    assert!(list.contains("选择 Top 5"));
    assert!(list.contains(" checked"));
    assert!(list.contains("data-triage-reject=\"bugs\""));
    assert!(list.contains("kind-micro-tag"));

    let trace_items = [
        ToolTraceItem {
            tool_name: "read_file".into(),
            target_summary: "src/main.rs".into(),
            dot: DotSemantic::Abnormal,
            status_text: "待审".into(),
        },
        ToolTraceItem {
            tool_name: "exec_command".into(),
            target_summary: "  ".into(),
            dot: DotSemantic::Normal,
            status_text: "完成".into(),
        },
    ];
    let mut folds = FoldSet::new();
    let closed = render_tool_trace_fold("trace:1", &folds, &trace_items);
    assert!(closed.contains("1 待拍板"));
    assert!(closed.contains("展开 2 项"));
    assert!(!closed.contains("tool-trace-list"));
    folds.open("trace:1");
    let opened = render_tool_trace_fold("trace:1", &folds, &trace_items);
    assert!(opened.contains("收起工具"));
    assert!(opened.contains("tool-trace-list"));
    assert_eq!(opened.matches("tool-trace-code").count(), 1);
    assert_eq!(render_tool_trace_fold("trace:1", &folds, &[]), "");

    let server = McpServerRow {
        name: "playwright".into(),
        enabled: true,
        transport: "streamable_http".into(),
        command: String::new(),
        args: vec![],
        url: "http://127.0.0.1:9000".into(),
        description: String::new(),
        connected: false,
        cached_tool_count: 0,
        last_error: None,
    };
    assert_eq!(server.target_summary(), "HTTP · http://127.0.0.1:9000");
    let stdio = McpServerRow {
        transport: "stdio".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "thing".into()],
        url: String::new(),
        ..server.clone()
    };
    assert_eq!(stdio.target_summary(), "stdio · npx -y thing");
    let bare = McpServerRow {
        transport: "stdio".into(),
        command: String::new(),
        args: vec![],
        ..server.clone()
    };
    assert_eq!(bare.target_summary(), "stdio");
    assert_eq!(render_selected_mcp_pills_bar(&[]), "");
    assert!(render_selected_mcp_pills_bar(&["playwright".into()]).contains("playwright ×"));
    let cands = [McpCandidateRow {
        name: "cand".into(),
        source_kind: "codex".into(),
        transport: "stdio".into(),
        target_summary: "stdio · npx".into(),
        already_configured: false,
    }];
    let selected = ["playwright".to_string()];
    let compact = render_mcp_picker_chip(&[server.clone()], &[], &selected, false);
    assert!(compact.contains("本轮已勾选 ✓"));
    let full = render_mcp_picker_chip(&[server], &cands, &selected, true);
    assert!(full.contains("待探活"));
    assert!(full.contains("一键导入"));
    assert!(full.contains("保存 MCP"));
    let none = render_mcp_picker_chip(&[], &[], &[], false);
    assert!(none.contains("当前尚未配置 MCP 服务"));
    assert!(none.contains("管理 MCP 服务器池"));

    let mut conn = ClientConnectionState::default();
    conn.set_endpoint("100.88.14.22").expect("endpoint");
    conn.account_handle = "fanzhang".into();
    conn.connected_host_id = "mac-studio".into();
    conn.bearer_token = "ha_live_9f2a7c04e8b1c810".into();
    conn.last_probe_ok = Some(true);
    let hosts = [DiscoveredHostNode {
        host_id: "mac-studio".into(),
        display_name: "Mac Studio".into(),
        lease_role_label: "主控".into(),
        tailscale_host: "100.88.14.22".into(),
        lan_host: "192.168.31.18".into(),
        online: true,
    }];
    let endpoint = render_endpoint_account_chip(&conn, &hosts, Some(RemoteAuthIssueKind::Http401Unauthorized));
    assert!(endpoint.contains("远端访问令牌未授权 (401)"));
    assert!(endpoint.contains("ha_liv••••••••c810"));
    assert!(endpoint.contains("正常连接"));
    assert!(endpoint.contains("401/403 与网关重定向自检通过"));
    conn.last_probe_ok = None;
    let probe_unknown = render_endpoint_account_chip(&conn, &hosts, None);
    assert!(probe_unknown.contains("尚未探活"));
    conn.last_probe_ok = Some(false);
    let probe_fail = render_endpoint_account_chip(&conn, &hosts, None);
    assert!(probe_fail.contains("连接异常 · 请核对 IP 或令牌"));

    let st = ProviderModelViewState::default();
    let picker = render_provider_model_picker_with_pool(&st, &[], "", true, true);
    assert!(picker.contains("独立审计槽位（锁定）"));
    assert!(picker.contains("14% · 36.8K / 262K"));
    assert!(picker.contains("已启用"));
    assert!(picker.contains(">开<"));
    let pool = [ProviderPoolOption {
        id: "p1".into(),
        label: "Codex OAuth".into(),
        kind: "responses".into(),
        protocol: "https".into(),
        base_url: "https://example.invalid".into(),
        enabled: true,
        max_tokens: 262_144,
        models: vec!["gpt-5.3-codex".into(), "m2".into()],
        healthy: true,
        quota_note: String::new(),
    }];
    let picked = render_provider_model_picker_with_pool(&st, &pool, "p1", false, false);
    assert!(picked.contains("data-bop-arg1=\"gpt-5.3-codex\""));
    assert!(picked.contains("v2-pick-row is-selected"));
    assert!(!picked.contains("独立审计槽位（锁定）"));
    let no_limits = ProviderModelViewState {
        context_limit_tokens: 0,
        project_override_enabled: false,
        turbo_enabled: false,
        ..ProviderModelViewState::default()
    };
    let no_budget = render_provider_model_picker_with_pool(&no_limits, &[], "", false, true);
    assert!(no_budget.contains("0% · 36.8K / 0K"));
    assert!(no_budget.contains("跟随全局"));
    assert!(no_budget.contains(">关<"));
}

#[test]
fn z3g_present_deliverable_renders_all_variants() {
    let items = vec![
        PresentItem::Image {
            path_or_url: "/Volumes/extension/out/shot_01.jpg".into(),
            caption: Some("样张 01".into()),
        },
        PresentItem::Image {
            path_or_url: "data:image/png;base64,AAAA".into(),
            caption: None,
        },
        PresentItem::MarkdownFile {
            path: "/Volumes/extension/docs/SPEC.md".into(),
            label: None,
        },
        PresentItem::HtmlFile {
            path: "/Volumes/extension/docs/demo.html".into(),
            label: Some("演示".into()),
        },
        PresentItem::Html {
            title: None,
            html_snippet: "<p>x</p>".into(),
        },
        PresentItem::File {
            path: "/Volumes/extension/out/data.bin".into(),
            label: None,
        },
        PresentItem::Link {
            url: "https://example.invalid/x".into(),
            label: None,
        },
        PresentItem::ChangesDiff {
            file_count: 19,
            net_delta_label: "+3433 / -1".into(),
        },
        PresentItem::Markdown {
            title: Some("总结".into()),
            content: "**bold**".into(),
        },
        PresentItem::Mermaid {
            title: None,
            code: "graph TD; A-->B".into(),
        },
        PresentItem::Table {
            caption: Some("门禁结果".into()),
            headers: vec!["模块".into(), "状态".into()],
            rows: vec![vec!["ha-ui".into(), "20 passed".into()]],
            status_col_idx: Some(1),
        },
    ];
    let html = render_present_deck_html("", &items);
    assert!(html.contains("/api/query/fs/raw?path=/Volumes/extension/out/shot_01.jpg"));
    assert!(html.contains(r#"src="data:image/png;base64,AAAA""#));
    assert!(html.contains(">SPEC.md</button>"));
    assert!(html.contains(r#"data-open-html="/Volumes/extension/docs/demo.html""#));
    assert!(html.contains("内联交互预览"));
    assert!(html.contains(r#"data-open-raw-file="/Volumes/extension/out/data.bin""#));
    assert!(html.contains(r#"data-open-ext-url="https://example.invalid/x""#));
    assert!(html.contains("19 个文件变更集 Diff"));
    assert!(html.contains("inline-md-head"));
    assert!(html.contains("graph TD") || html.contains("mermaid"));
    assert!(html.contains("门禁结果"));
    assert!(html.contains("20 passed"));
    assert!(html.contains("status-dot is-ok"));
    assert!(html.find("photo-grid-2").unwrap() < html.find("deliverable-links").unwrap());
    assert_eq!(render_present_deck_html("", &[]), "");
    assert_eq!(render_hairline_table(None, &[], &[], None), "");
    let diff = render_unified_diff_card("crates/ha-ui/src/lib.rs", "+2 / -1", "-old\n+new");
    assert!(diff.contains("status-dot is-prob"));
    assert!(diff.contains("status-dot is-ok"));
}

#[test]
fn z3g_task_action_strip_preserves_cards_tree_history_and_svg() {
    let worker: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-w1",
        "title": "WASM 路由表验证",
        "directive": "verify",
        "agentKey": "proj-1:explicit",
        "subagentRole": "worker",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-19T00:00:00Z",
        "updatedAt": "2026-12-19T00:00:00Z"
    }))
    .expect("worker snapshot");
    let card = render_task_action_card(&worker);
    assert!(card.contains("Worker"));
    assert!(card.contains(r#"data-drill-task="task-w1""#));
    assert!(card.contains(r#"data-select-session="proj-1:explicit""#));
    assert!(card.contains(r#"data-task-act="stop""#));
    assert!(card.contains(r#"data-task-act="inspect_session""#) || !card.contains("accept_close"));

    let reviewer: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-r1",
        "title": "独立门禁签发",
        "directive": "review",
        "subagentRole": "reviewer",
        "ownerEpoch": 1,
        "status": "ready_for_review",
        "reviewReceipts": [{
            "receiptId": "rcpt-1",
            "reviewerTaskId": "task-r1",
            "reviewerAgentKey": "sub:reviewer",
            "verdict": "pass",
            "summary": "ok",
            "issuedAt": "2026-12-19T00:00:00Z"
        }],
        "createdAt": "2026-12-19T00:00:00Z",
        "updatedAt": "2026-12-19T00:00:00Z"
    }))
    .expect("reviewer snapshot");
    let review_card = render_task_action_card(&reviewer);
    assert!(review_card.contains(r#"data-task-act="accept_close""#));
    assert!(review_card.contains("查看 Review 留痕"));

    let root: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "rn-root",
        "title": "修复路由抖动",
        "directive": "fix",
        "projectId": "proj-1",
        "agentKey": "proj-1:implicit",
        "ownerEpoch": 1,
        "status": "running",
        "turnCount": 7,
        "waitingQuestion": "是否继续？",
        "createdAt": "2026-12-20T01:00:00Z",
        "updatedAt": "2026-12-20T02:00:00Z"
    }))
    .expect("root snapshot");
    let child: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "rn-child",
        "parentTaskId": "rn-root",
        "subagentRole": "worker",
        "title": "更新节点映射",
        "directive": "update",
        "projectId": "proj-1",
        "agentKey": "proj-1:implicit",
        "ownerEpoch": 1,
        "status": "succeeded",
        "turnCount": 3,
        "createdAt": "2026-12-20T01:10:00Z",
        "updatedAt": "2026-12-20T02:05:00Z"
    }))
    .expect("child snapshot");
    let tree = build_task_tree_nodes(&[&root, &child]);
    let live = render_live_task_tree_html_with_runtime(&tree, false, &std::collections::BTreeMap::new());
    assert!(live.contains("node-subline"));
    assert!(live.contains("是否继续？"));
    assert!(live.contains("is-done"));
    let compact = render_live_task_tree_html_with_runtime(&tree, true, &std::collections::BTreeMap::new());
    assert!(!compact.contains("node-subline"));

    let hist_root: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "rn-hist-root",
        "title": "历史根",
        "directive": "install",
        "projectId": "proj-1",
        "agentKey": "proj-1:implicit",
        "ownerEpoch": 1,
        "status": "succeeded",
        "turnCount": 3,
        "createdAt": "2026-12-19T01:00:00Z",
        "updatedAt": ""
    }))
    .expect("hist root");
    let hist_child: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "rn-hist-child",
        "parentTaskId": "rn-hist-root",
        "subagentRole": "worker",
        "title": "执行安装自检",
        "directive": "check",
        "projectId": "proj-1",
        "agentKey": "proj-1:implicit",
        "ownerEpoch": 1,
        "status": "succeeded",
        "turnCount": 2,
        "createdAt": "2026-12-19T02:00:00Z",
        "updatedAt": "2026-12-19T02:20:00Z"
    }))
    .expect("hist child");
    let hist = build_task_tree_nodes(&[&hist_root, &hist_child]);
    let mut folds = FoldSet::new();
    let closed = render_history_task_tree_item_html(&hist[0], &folds);
    assert!(closed.contains("1 个子任务"));
    assert!(closed.contains("12-19 01:00"));
    assert!(!closed.contains("执行安装自检"));
    folds.open("hist_tree:rn-hist-root");
    let opened = render_history_task_tree_item_html(&hist[0], &folds);
    assert!(opened.contains("执行安装自检"));
    assert!(opened.contains(r#"aria-expanded="true""#));

    let svg = render_execution_chain_svg(&root, "隐式编排");
    assert!(svg.contains("任务执行链路图"));
    assert!(svg.contains("#22c55e"));
    assert!(svg.contains("#161616"));
    let plain_svg = render_execution_chain_svg(&reviewer, "  ");
    assert!(plain_svg.contains("审阅") || plain_svg.contains("验收"));
}
