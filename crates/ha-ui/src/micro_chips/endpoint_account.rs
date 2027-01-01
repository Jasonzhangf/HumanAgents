//! Tier-1 Shared Micro-Chip `MC10 EndpointAccountChip` (`O01 + O02 + O03 + O05 + O06 + MC12`).

// @chip:circuit-pure

use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::micro_chips::section_fold::render_sec_label;
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, is_android_local_host_mode, is_remote_ui_only_client,
    lookup_remote_auth_issue_meta, supports_client_app_ota, ui_l0_dom_projection,
    ui_l0_view_guard, ClientBootstrap, ClientConnectionState, ClientPlatform, ConnProfileKind,
    RemoteAuthIssueKind, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{CompositeChip, Effect};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy)]
pub struct EndpointAccountReq<'a> {
    pub conn: &'a ClientConnectionState,
    pub hosts: &'a [DiscoveredHostNode],
    pub active_auth_issue: Option<RemoteAuthIssueKind>,
    pub bootstrap: Option<&'a ClientBootstrap>,
}
#[derive(Clone, Copy)]
pub struct ValidatedEndpointAccountReq<'a>(EndpointAccountReq<'a>);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for EndpointAccountReq<'a> {
    type Output = ValidatedEndpointAccountReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedEndpointAccountReq(req))
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedEndpointAccountReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_endpoint_account_chip(
            req.0.conn,
            req.0.hosts,
            req.0.active_auth_issue,
            req.0.bootstrap,
        ))
    }
}

pub const CHIP_CHAIN_UI_V2_ENDPOINT_ACCOUNT_CHIP: ChipChainSpec<2> = ChipChainSpec::new(
    "UiV2EndpointAccountChip",
    "endpoint_account_req",
    "endpoint_account_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "endpoint_account_req", "validated_endpoint_account", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "validated_endpoint_account", "endpoint_account_html", Effect::Pure),
    ],
);

pub fn ui_v2_endpoint_account_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, EndpointAccountReq<'a>, String> {
    Chain2::new(
        &CHIP_CHAIN_UI_V2_ENDPOINT_ACCOUNT_CHIP,
        ui_l0_view_guard,
        ui_l0_dom_projection,
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredHostNode {
    pub host_id: String,
    pub display_name: String,
    pub lease_role_label: String,
    pub tailscale_host: String,
    pub lan_host: String,
    pub online: bool,
    #[serde(default)]
    pub is_self: bool,
}

pub fn is_loopback_or_empty_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    h.is_empty()
        || h == "127.0.0.1"
        || h.eq_ignore_ascii_case("localhost")
        || h == "::1"
}

pub fn render_endpoint_account_chip(
    conn: &ClientConnectionState,
    hosts: &[DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
) -> String {
    render_endpoint_account_chip_with_bootstrap(conn, hosts, active_auth_issue, None)
}

pub fn render_endpoint_account_chip_with_bootstrap(
    conn: &ClientConnectionState,
    hosts: &[DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
    bootstrap: Option<&ClientBootstrap>,
) -> String {
    ui_v2_endpoint_account_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            EndpointAccountReq {
                conn,
                hosts,
                active_auth_issue,
                bootstrap,
            },
        )
        .unwrap_or_default()
}

fn emit_endpoint_account_chip(
    conn: &ClientConnectionState,
    hosts: &[DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
    bootstrap: Option<&ClientBootstrap>,
) -> String {
    let android_local_host = bootstrap.is_some_and(is_android_local_host_mode);
    let mut out = String::with_capacity(3200);
    out.extend(active_auth_issue.map(|issue_kind| {
        let meta = lookup_remote_auth_issue_meta(issue_kind);
        format!(
            r#"<div class="context-notice-pill" style="flex-direction:column;align-items:flex-start;gap:4px;"><div>{}</div><div style="font-size:11.5px;color:var(--text-2);">{}</div></div>"#,
            render_dot_label(meta.dot, meta.title, true),
            escape_html(meta.guidance)
        )
    }));

    let health_label = mux::priority_mux_owned(
        [
            (
                conn.last_probe_ok == Some(false),
                render_dot_label(DotSemantic::Abnormal, "连接异常 · 请核对 IP 或令牌", true),
            ),
            (
                conn.last_probe_ok == Some(true),
                render_dot_label(DotSemantic::Normal, "连接验证通过", true),
            ),
        ],
        render_dot_label(DotSemantic::None, "尚未探活", false),
    );
    let manual_fields_html = format!(
        r#"<div class="mono-field-row"><div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--text-2);"><span>自定义地址</span><span>仅在无法自动发现时使用</span></div><input type="text" class="mono-input" id="input-daemon-url" value="{}" autocomplete="off" /></div><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;font-size:11.5px;color:var(--text-2);"><span>访问令牌</span><button type="button" class="text-link-mini" data-ui-act="toggle-token-vis" style="color:var(--text);">{}</button></div><input type="text" class="mono-input" id="input-daemon-token" value="{}" autocomplete="off" /><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-top:4px;"><span style="font-size:11px;color:var(--text-3);">{health_label}</span><button type="button" class="mini-pill-action" data-ui-act="save-probe-conn" style="background:var(--text);color:var(--bg);font-weight:650;">保存并连接</button></div></div>"#,
        escape_html(&conn.active_url),
        mux::mux2(conn.token_masked, "显示明文", "隐藏"),
        escape_html(&conn.display_token())
    );

    let body = android_local_host
        .then(|| {
            emit_android_local_host_body(
                conn,
                hosts,
                active_auth_issue,
                &manual_fields_html,
                bootstrap.and_then(|b| b.app_version_name.as_deref()),
            )
        })
        .unwrap_or_else(|| {
            emit_desktop_endpoint_body(
                conn,
                hosts,
                active_auth_issue,
                &manual_fields_html,
                bootstrap,
            )
        });
    out.push_str(&body);
    out
}

fn client_version_check_label(app_version_name: Option<&str>) -> String {
    let clean = app_version_name.map(str::trim).filter(|s| !s.is_empty());
    mux::mux_opt_lazy(
        clean,
        |v| format!("{} · 检查更新 ›", escape_html(v)),
        || "检查更新 ›".to_string(),
    )
}

fn render_account_section(conn: &ClientConnectionState) -> String {
    let logged_in = !conn.account_handle.trim().is_empty();
    let title = mux::mux2_owned(
        logged_in,
        format!("已登录：{}", escape_html(conn.account_handle.trim())),
        "未登录账号".to_string(),
    );
    let sub = mux::mux2(logged_in, "已同步账号下的可用机器", "登录账号以连接其他机器");
    let act = mux::mux2(logged_in, "logout-account", "open-login");
    let trailing = mux::mux2(logged_in, "退出登录", "登录 ›");
    format!(
        r#"<div class="group-box" id="ha-settings-account-row"><button type="button" class="group-item" data-ui-act="{act}"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:600;color:var(--text);">{title}</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">{sub}</div></div></div><span style="font-size:11.5px;color:var(--text-2);flex-shrink:0;">{trailing}</span></button></div>"#,
        render_icon_svg(IconId::SysAccount, 18, mux::mux2(logged_in, DotSemantic::Normal, DotSemantic::None)),
    )
}

fn render_clean_machine_row(h: &DiscoveredHostNode, is_cur: bool) -> String {
    let dot = mux::mux2(
        !h.online,
        DotSemantic::Abnormal,
        mux::mux2(is_cur, DotSemantic::Normal, DotSemantic::None),
    );
    let right_txt = mux::priority_mux(
        [(is_cur, "当前使用"), (!h.online, "离线")],
        "在线",
    );
    let weight = mux::mux2(is_cur, "650", "500");
    let right_style = mux::mux2(is_cur, "var(--text);font-weight:600", "var(--text-3)");
    format!(
        r#"<button type="button" class="group-item" data-pick-host="{}"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:{weight};color:var(--text);">{}</div></div></div><span style="font-size:11.5px;color:{right_style};flex-shrink:0;">{right_txt}</span></button>"#,
        escape_html(&h.host_id),
        render_icon_svg(IconId::SysHost, 18, dot),
        escape_html(&h.display_name),
    )
}

fn emit_android_local_host_body(
    conn: &ClientConnectionState,
    hosts: &[DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
    manual_fields_html: &str,
    app_version_name: Option<&str>,
) -> String {
    let mut out = String::new();
    let local_name = hosts
        .iter()
        .find(|h| h.is_self)
        .map(|h| h.display_name.as_str())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("localhost"))
        .unwrap_or("本机");
    let connected_is_local = conn.profile == ConnProfileKind::Localhost
        || hosts
            .iter()
            .find(|h| h.host_id == conn.connected_host_id)
            .is_some_and(|h| h.is_self);
    let remote_hosts: Vec<&DiscoveredHostNode> = hosts.iter().filter(|h| !h.is_self).collect();
    let remote_online = remote_hosts.iter().filter(|h| h.online).count();

    out.push_str(&render_sec_label("账号", ""));
    out.push_str(&render_account_section(conn));

    out.push_str(&render_sec_label(
        "可用机器",
        &format!("在线 {}", remote_online + 1),
    ));

    let local_dot = mux::mux2(
        connected_is_local,
        mux::mux2(
            conn.last_probe_ok == Some(false),
            DotSemantic::Abnormal,
            DotSemantic::Normal,
        ),
        DotSemantic::None,
    );
    let local_badge = mux::mux2(connected_is_local, "当前使用", "切回本机");
    let local_row = format!(
        r#"<button type="button" class="group-item" data-pick-conn="{:?}" data-conn-raw="http://127.0.0.1:10086"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:{};color:var(--text);">本机独立运行 · {}</div></div></div><span style="font-size:11.5px;color:{};flex-shrink:0;">{}</span></button>"#,
        ConnProfileKind::Localhost,
        render_icon_svg(ConnProfileKind::Localhost.icon(), 18, local_dot),
        mux::mux2(connected_is_local, "650", "500"),
        escape_html(local_name),
        mux::mux2(connected_is_local, "var(--text);font-weight:600", "var(--text-3)"),
        escape_html(local_badge),
    );
    let mut machine_rows_html = local_row;
    for h in &remote_hosts {
        let is_cur = !connected_is_local && h.host_id == conn.connected_host_id;
        machine_rows_html.push_str(&render_clean_machine_row(h, is_cur));
    }
    out.push_str(&format!(r#"<div class="group-box">{machine_rows_html}</div>"#));

    let cta_row = mux::mux2_owned(
        connected_is_local,
        PlanarGroupRow {
            leading_icon: Some((IconId::SysProvider, DotSemantic::Normal)),
            title: "配置本机 Provider 与模型".to_string(),
            subtitle: Some("添加或编辑本机模型接口（BYOM / RCC）".to_string()),
            trailing_text: Some("去配置 Provider →".to_string()),
            trailing_dot: DotSemantic::None,
            action_attr: Some(("data-server-tab".to_string(), "providers".to_string())),
            highlighted: true,
        },
        PlanarGroupRow {
            leading_icon: Some((IconId::SysProvider, DotSemantic::Normal)),
            title: "配置当前机器 Provider 与模型".to_string(),
            subtitle: Some("编辑当前所连机器的模型连接池与路由".to_string()),
            trailing_text: Some("去配置 Provider →".to_string()),
            trailing_dot: DotSemantic::None,
            action_attr: Some(("data-server-tab".to_string(), "providers".to_string())),
            highlighted: true,
        },
    );
    out.push_str(&render_planar_group_box(&[cta_row]));

    let manual_open = mux::mux2(
        active_auth_issue.is_some() || conn.last_probe_ok == Some(false),
        " open",
        "",
    );
    out.push_str(&format!(
        r#"<details class="group-box" style="margin-top:8px;"{manual_open}><summary style="cursor:pointer;padding:10px 12px;font-size:12px;color:var(--text-2);font-weight:500;">手动输入地址与访问令牌（高级）</summary>{manual_fields_html}</details>"#,
    ));

    let footer_rows = vec![PlanarGroupRow::interactive(
        None,
        "App 客户端版本检查",
        None,
        client_version_check_label(app_version_name),
        "data-ui-act",
        "client-check-update",
    )];
    out.push_str(&render_planar_group_box(&footer_rows));
    out
}

fn emit_desktop_endpoint_body(
    conn: &ClientConnectionState,
    hosts: &[DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
    manual_fields_html: &str,
    bootstrap: Option<&ClientBootstrap>,
) -> String {
    let remote_only = bootstrap.is_some_and(is_remote_ui_only_client);
    let is_harmony = bootstrap.is_some_and(|b| b.platform == ClientPlatform::Harmony);
    let show_app_ota = bootstrap.is_some_and(supports_client_app_ota);
    let app_version_name = bootstrap.and_then(|b| b.app_version_name.as_deref());
    let mut out = String::new();

    out.push_str(&render_sec_label("账号", ""));
    out.push_str(&render_account_section(conn));

    let online_cnt = hosts.iter().filter(|h| h.online).count();
    out.push_str(&render_sec_label(
        "可用机器",
        &format!("在线 {online_cnt}/{}", hosts.len()),
    ));

    let mut machine_rows_html = String::new();
    let local_is_cur = !remote_only && conn.profile == ConnProfileKind::Localhost;
    machine_rows_html.extend((!remote_only).then(|| {
        let local_dot = mux::mux2(local_is_cur, DotSemantic::Normal, DotSemantic::None);
        let local_badge = mux::mux2(local_is_cur, "当前使用", "切回本机");
        format!(
            r#"<button type="button" class="group-item" data-pick-conn="{:?}" data-conn-raw="http://127.0.0.1:10086"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:{};color:var(--text);">本机</div></div></div><span style="font-size:11.5px;color:{};flex-shrink:0;">{}</span></button>"#,
            ConnProfileKind::Localhost,
            render_icon_svg(ConnProfileKind::Localhost.icon(), 18, local_dot),
            mux::mux2(local_is_cur, "650", "500"),
            mux::mux2(local_is_cur, "var(--text);font-weight:600", "var(--text-3)"),
            escape_html(local_badge),
        )
    }));
    for h in hosts {
        let is_cur = !local_is_cur && h.host_id == conn.connected_host_id;
        machine_rows_html.push_str(&render_clean_machine_row(h, is_cur));
    }
    machine_rows_html.extend(remote_only.then(|| {
        r#"<button type="button" class="group-item" data-ui-act="open-machine-switcher"><div style="min-width:0;"><div style="font-weight:500;color:var(--text);">切换可用机器</div></div><span style="font-size:11.5px;color:var(--text-2);flex-shrink:0;">打开 ›</span></button>"#
    }));
    out.push_str(&format!(r#"<div class="group-box">{machine_rows_html}</div>"#));

    let manual_open = mux::mux2(
        active_auth_issue.is_some() || conn.last_probe_ok == Some(false),
        " open",
        "",
    );
    out.push_str(&format!(
        r#"<details class="group-box" style="margin-top:8px;"{manual_open}><summary style="cursor:pointer;padding:10px 12px;font-size:12px;color:var(--text-2);font-weight:500;">手动输入地址与访问令牌（高级）</summary>{manual_fields_html}</details>"#,
    ));

    let mut footer_rows = Vec::new();
    footer_rows.extend(is_harmony.then(|| {
        vec![
            PlanarGroupRow::interactive(
                None,
                "检查客户端 OTA 更新",
                None,
                client_version_check_label(app_version_name),
                "data-ui-act",
                "client-check-update",
            ),
            PlanarGroupRow::interactive(
                None,
                "自动检查客户端 OTA",
                Some("启动与回前台时自动检测并热更新客户端界面".to_string()),
                "切换",
                "data-ui-act",
                "harmony-toggle-auto-ota",
            ),
            PlanarGroupRow::interactive(
                None,
                "CEO 全局悬浮球",
                Some("在其他应用上方快速唤起 CEO 会话".to_string()),
                "切换",
                "data-ui-act",
                "harmony-toggle-float",
            ),
            PlanarGroupRow::interactive(
                None,
                "退出后自动变为悬浮球",
                Some("返回桌面时自动收起为贴边悬浮球".to_string()),
                "切换",
                "data-ui-act",
                "harmony-toggle-auto-float",
            ),
        ]
    }).into_iter().flatten());
    footer_rows.extend((!is_harmony && show_app_ota).then(|| {
        PlanarGroupRow::interactive(
            None,
            "App 客户端版本检查",
            None,
            client_version_check_label(app_version_name),
            "data-ui-act",
            "client-check-update",
        )
    }));
    footer_rows.push(PlanarGroupRow::interactive(
        Some((IconId::SysProvider, DotSemantic::Normal)),
        "配置当前机器 Provider 与模型",
        None,
        "去配置 Provider →",
        "data-server-tab",
        "providers",
    ));
    out.push_str(&render_planar_group_box(&footer_rows));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_clean_machine_first_list_account_and_401_self_heal_banner() {
        let mut conn = ClientConnectionState::default();
        conn.set_endpoint("100.88.14.22").unwrap();
        conn.account_handle = "fanzhang".into();
        conn.connected_host_id = "mac-studio".into();
        conn.bearer_token = "ha_live_9f2a7c04e8b1c810".into();
        conn.last_probe_ok = Some(true);
        conn.last_probe_latency_ms = Some(18);

        let hosts = vec![
            DiscoveredHostNode {
                host_id: "mac-studio".into(),
                display_name: "Mac Studio M3 Ultra".into(),
                lease_role_label: "主控 active_ceo".into(),
                tailscale_host: "100.88.14.22".into(),
                lan_host: "192.168.31.18".into(),
                online: true,
                is_self: true,
            },
            DiscoveredHostNode {
                host_id: "win-acer".into(),
                display_name: "Acer Swift Windows".into(),
                lease_role_label: "Node Master".into(),
                tailscale_host: "100.88.14.39".into(),
                lan_host: "192.168.31.46".into(),
                online: false,
                is_self: false,
            },
        ];

        let html = render_endpoint_account_chip(
            &conn,
            &hosts,
            Some(RemoteAuthIssueKind::Http401Unauthorized),
        );
        assert!(html.contains("远端访问令牌未授权 (401)"));
        assert!(html.contains("已登录：fanzhang"));
        assert!(html.contains(r#"data-ui-act="logout-account""#));
        assert!(html.contains("ha_liv••••••••c810"));
        assert!(html.contains("Mac Studio M3 Ultra"));
        assert!(html.contains("Acer Swift Windows"));
        assert!(html.contains("离线"));
        assert!(!html.contains("· Tailscale"));
        assert!(!html.contains("· LAN"));
        assert!(!html.contains("ZTerm 中继"));
        assert!(html.contains("去配置 Provider →"));
    }

    #[test]
    fn surfaces_this_phone_local_first_on_android_local_host_mode() {
        use crate::ops::{ClientCapabilities, ClientPlatform};

        let mut conn = ClientConnectionState::default();
        conn.set_endpoint("http://127.0.0.1:10086").unwrap();
        let boot = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Android,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_endpoint_switcher: true,
                supports_storage_bridge: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://127.0.0.1:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: Some("v0.5.5".to_string()),
        };
        let hosts = vec![DiscoveredHostNode {
            host_id: "mac-studio".into(),
            display_name: "Mac Studio".into(),
            lease_role_label: "主控".into(),
            tailscale_host: "100.88.14.22".into(),
            lan_host: "192.168.31.18".into(),
            online: true,
            is_self: false,
        }];
        let html = render_endpoint_account_chip_with_bootstrap(&conn, &hosts, None, Some(&boot));
        let local_pos = html.find("本机独立运行").expect("missing local label");
        let cta_pos = html.find("去配置 Provider →").expect("missing provider cta");
        assert!(local_pos < cta_pos, "local mode row should appear before provider CTA");
        assert!(html.contains(r#"data-conn-raw="http://127.0.0.1:10086""#));
        assert!(html.contains(r#"data-server-tab="providers""#));
        assert!(html.contains("配置本机 Provider 与模型"));
        assert!(html.contains("Mac Studio"));
        assert!(!html.contains("LAN 192.168.31.18"));
        assert!(!html.contains("· Tailscale"));
        assert!(!html.contains("ZTerm 中继"));
        assert!(html.contains("v0.5.5"));

        // When connected to a remote host on Android, show local switch-back + remote machine row
        conn.connected_host_id = "mac-studio".into();
        conn.set_endpoint("http://100.88.14.22:10086").unwrap();
        let remote_html = render_endpoint_account_chip_with_bootstrap(&conn, &hosts, None, Some(&boot));
        assert!(remote_html.contains("切回本机"));
        assert!(remote_html.contains("配置当前机器 Provider 与模型"));
        assert!(remote_html.contains("可用机器"));
        assert!(!remote_html.contains("· Tailscale"));
    }

    #[test]
    fn harmony_remote_only_hides_localhost_and_shows_ui_ota_and_float_controls() {
        use crate::ops::{ClientCapabilities, ClientPlatform};

        let mut conn = ClientConnectionState::default();
        conn.set_endpoint("http://100.88.14.22:10086").unwrap();
        conn.connected_host_id = "mac-studio".into();
        let harmony_boot = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Harmony,
            mode: "remote-ui-only".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: true,
                can_host_local_daemon: false,
                supports_endpoint_switcher: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://100.88.14.22:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: Some("0.1.18".to_string()),
        };
        let hosts = vec![DiscoveredHostNode {
            host_id: "mac-studio".into(),
            display_name: "Mac Studio".into(),
            lease_role_label: "主控".into(),
            tailscale_host: "100.88.14.22".into(),
            lan_host: "192.168.31.18".into(),
            online: true,
            is_self: true,
        }];
        let html =
            render_endpoint_account_chip_with_bootstrap(&conn, &hosts, None, Some(&harmony_boot));
        assert!(html.contains("可用机器"));
        assert!(!html.contains("127.0.0.1:10086"));
        assert!(!html.contains("App 客户端版本检查"));
        assert!(html.contains("检查客户端 OTA 更新"));
        assert!(html.contains("自动检查客户端 OTA"));
        assert!(html.contains(r#"data-ui-act="harmony-toggle-auto-ota""#));
        assert!(html.contains(r#"data-ui-act="harmony-toggle-float""#));
        assert!(html.contains(r#"data-ui-act="harmony-toggle-auto-float""#));
        assert!(html.contains(r#"data-ui-act="open-machine-switcher""#));
        assert!(!html.contains("[本机]"));
        assert!(!html.contains("本机"));
        assert!(html.contains("Mac Studio"));
        assert!(!html.contains("· Tailscale"));
        assert!(!html.contains("· LAN"));
        assert!(html.contains("配置当前机器 Provider 与模型"));
    }
}
