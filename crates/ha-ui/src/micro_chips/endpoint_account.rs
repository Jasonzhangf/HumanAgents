//! Tier-1 Shared Micro-Chip `MC10 EndpointAccountChip` (`O01 + O02 + O03 + O05 + O06 + MC12`).

// @chip:circuit-pure

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::micro_chips::section_fold::{render_sec_label, render_sec_label_raw};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, is_android_local_host_mode, lookup_remote_auth_issue_meta, ui_l0_dom_projection,
    ui_l0_view_guard, ClientBootstrap, ClientConnectionState, ConnProfileKind,
    RemoteAuthIssueKind, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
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

#[compile_chips(typed)]
pub fn ui_v2_endpoint_account_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, EndpointAccountReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2EndpointAccountChip",
        "endpoint_account_req",
        "endpoint_account_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "endpoint_account_req",
                "validated_endpoint_account",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_endpoint_account",
                "endpoint_account_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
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

fn format_host_endpoint_summary(h: &DiscoveredHostNode) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(2);
    if !is_loopback_or_empty_host(&h.lan_host) {
        parts.push(format!("LAN {}", h.lan_host.trim()));
    }
    if !is_loopback_or_empty_host(&h.tailscale_host)
        && h.tailscale_host.trim() != h.lan_host.trim()
    {
        parts.push(format!("Tailscale {}", h.tailscale_host.trim()));
    }
    if parts.is_empty() {
        if h.is_self {
            "本机内核（尚未获取局域网 IP）".to_string()
        } else {
            "经 ZTerm 账号中继可达".to_string()
        }
    } else {
        parts.join(" · ")
    }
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
    let active_host = hosts
        .iter()
        .find(|h| h.host_id == conn.connected_host_id)
        .or_else(|| hosts.first());

    let mut presets: Vec<(ConnProfileKind, String, String, &str)> = Vec::new();
    if android_local_host {
        let local_name = hosts
            .iter()
            .find(|h| h.is_self)
            .map(|h| h.display_name.as_str())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("localhost"))
            .unwrap_or("本机手机");
        let has_local_lan = hosts
            .iter()
            .any(|h| h.is_self && !is_loopback_or_empty_host(&h.lan_host));
        presets.push((
            ConnProfileKind::Localhost,
            format!("本机手机 · {local_name}"),
            "http://127.0.0.1:10086".to_string(),
            if has_local_lan { "本机直连" } else { "本机内核" },
        ));
    }
    active_host
        .into_iter()
        .for_each(|host| {
            if !is_loopback_or_empty_host(&host.tailscale_host) {
                presets.push((
                    ConnProfileKind::Tailscale,
                    format!("{} · Tailscale", host.display_name),
                    format!("{}:10086", host.tailscale_host.trim()),
                    "Tailscale",
                ));
            }
            if !is_loopback_or_empty_host(&host.lan_host) {
                presets.push((
                    ConnProfileKind::Lan,
                    format!("{} · LAN", host.display_name),
                    format!("{}:10086", host.lan_host.trim()),
                    "局域网",
                ));
            }
        });
    presets.extend(
        (!conn.connected_host_id.trim().is_empty()
            && !conn.connected_host_id.eq_ignore_ascii_case("localhost"))
        .then(|| {
            (
                ConnProfileKind::Relay,
                ConnProfileKind::Relay.label().to_string(),
                format!("relay.zterm.internal/{}", conn.connected_host_id),
                "中继",
            )
        }),
    );
    if !android_local_host {
        presets.push((
            ConnProfileKind::Localhost,
            ConnProfileKind::Localhost.label().to_string(),
            "127.0.0.1:10086".to_string(),
            "本机",
        ));
    }

    let latency_text = conn
        .last_probe_latency_ms
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_else(|| "待探活".to_string());

    let mut out = String::with_capacity(3200);
    out.extend(active_auth_issue.map(|issue_kind| {
        let meta = lookup_remote_auth_issue_meta(issue_kind);
        format!(
            r#"<div class="context-notice-pill" style="flex-direction:column;align-items:flex-start;gap:4px;"><div>{}</div><div style="font-size:11.5px;color:var(--text-2);">{}</div></div>"#,
            render_dot_label(meta.dot, meta.title, true),
            escape_html(meta.guidance)
        )
    }));

    out.push_str(&render_sec_label_raw(
        "连接线路与守护进程地址（ha.daemonBaseUrl）",
        &render_dot_label(conn.status_dot(), &latency_text, false),
    ));

    out.push_str(r#"<div class="group-box">"#);
    for (kind, preset_title, host_spec, est_lat) in presets {
        let is_active = conn.profile == kind;
        let dot = mux::mux2(
            is_active,
            mux::mux2(
                conn.last_probe_ok == Some(false),
                DotSemantic::Abnormal,
                DotSemantic::Normal,
            ),
            DotSemantic::None,
        );
        let right_txt = mux::mux2(is_active, "正常连接", est_lat);
        out.push_str(&format!(
            r#"<button type="button" class="group-item" data-pick-conn="{:?}" data-conn-raw="{}"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:{};color:{};">{}</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;font-family:var(--mono);">{}</div></div></div><span style="font-size:11.5px;color:{};flex-shrink:0;">{}</span></button>"#,
            kind,
            escape_html(&host_spec),
            render_icon_svg(kind.icon(), 18, dot),
            mux::mux2(is_active, "650", "500"),
            mux::mux2(is_active, "var(--text)", "var(--text)"),
            escape_html(&preset_title),
            escape_html(&host_spec),
            mux::mux2(is_active, "var(--text);font-weight:600", "var(--text-3)"),
            escape_html(right_txt)
        ));
    }
    if android_local_host {
        out.push_str(
            r#"<div class="mono-field-row" style="display:flex;align-items:center;justify-content:space-between;gap:8px;"><span style="font-size:11.5px;color:var(--text-2);">Android 本机内核与系统权限</span><div style="display:inline-flex;gap:6px;flex-shrink:0;"><button type="button" class="mini-pill-action" data-bop="android:local:open_permission_setup">权限向导</button><button type="button" class="mini-pill-action" data-bop="android:local:get_kernel_status">内核状态</button><button type="button" class="mini-pill-action" data-bop="android:local:restart_daemon">重启内核</button></div></div>"#,
        );
    }

    let health_label = mux::priority_mux_owned(
        [
            (
                conn.last_probe_ok == Some(false),
                render_dot_label(DotSemantic::Abnormal, "连接异常 · 请核对 IP 或令牌", true),
            ),
            (
                conn.last_probe_ok == Some(true),
                render_dot_label(DotSemantic::Normal, "401/403 与网关重定向自检通过", true),
            ),
        ],
        render_dot_label(DotSemantic::None, "尚未探活", false),
    );

    out.push_str(&format!(
        r#"<div class="mono-field-row"><div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--text-2);"><span>自定义 IP / 端口地址</span><span>支持 Tailscale / 局域网 / 域名</span></div><input type="text" class="mono-input" id="input-daemon-url" value="{}" autocomplete="off" /></div><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;font-size:11.5px;color:var(--text-2);"><span>远端访问令牌（Bearer Token）</span><button type="button" class="text-link-mini" data-ui-act="toggle-token-vis" style="color:var(--text);">{}</button></div><input type="text" class="mono-input" id="input-daemon-token" value="{}" autocomplete="off" /><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-top:4px;"><span style="font-size:11px;color:var(--text-3);">{health_label}</span><button type="button" class="mini-pill-action" data-ui-act="save-probe-conn" style="background:var(--text);color:var(--bg);font-weight:650;">保存并探活</button></div></div></div>"#,
        escape_html(&conn.active_url),
        mux::mux2(conn.token_masked, "显示明文", "隐藏"),
        escape_html(&conn.display_token())
    ));

    let online_cnt = hosts.iter().filter(|h| h.online).count();
    out.push_str(&render_sec_label(
        "App 登录账号与远端主机切换（ZTerm 身份）",
        &format!("在线 {}/{}", online_cnt, hosts.len()),
    ));

    let handle = mux::mux2(
        conn.account_handle.is_empty(),
        "未登录",
        conn.account_handle.as_str(),
    );
    let mut account_rows = vec![PlanarGroupRow::interactive(
        Some((IconId::SysAccount, DotSemantic::Normal)),
        format!("登录账号：{handle}"),
        Some("ZTerm 统一认证正常 · 点击切换账号".to_string()),
        "切换 ›",
        "data-ui-act",
        "switch-account",
    )];

    for h in hosts {
        let is_cur = h.host_id == conn.connected_host_id;
        let dot = mux::mux2(
            !h.online,
            DotSemantic::Abnormal,
            mux::mux2(is_cur, DotSemantic::Normal, DotSemantic::None),
        );
        let scope_tag = if h.is_self { "本机" } else { "远端" };
        account_rows.push(PlanarGroupRow::interactive(
            Some((IconId::SysHost, dot)),
            format!("[{scope_tag}] {}（{}）", h.display_name, h.lease_role_label),
            Some(format_host_endpoint_summary(h)),
            mux::mux2(is_cur, "当前连接", "切到此机"),
            "data-pick-host",
            h.host_id.clone(),
        ));
    }
    out.push_str(&render_planar_group_box(&account_rows));

    let mut footer_rows = Vec::new();
    if android_local_host {
        footer_rows.push(PlanarGroupRow::interactive(
            Some((IconId::SysGear, DotSemantic::None)),
            "Android 权限向导（一次性授权通知/存储/悬浮窗/OTA/电池）",
            None,
            "打开向导 ›",
            "data-bop",
            "android:local:open_permission_setup",
        ));
    }
    footer_rows.push(PlanarGroupRow::interactive(
        None,
        "App 客户端版本检查",
        None,
        "v0.3.2-wasm · 检查更新 ›",
        "data-ui-act",
        "client-check-update",
    ));
    footer_rows.push(PlanarGroupRow::interactive(
        Some((IconId::SysProvider, DotSemantic::Normal)),
        "管理当前所连远端服务器（Provider / QQBot / OTA）",
        None,
        "进入远端设置 →",
        "data-s-layer",
        "server",
    ));
    out.push_str(&render_planar_group_box(&footer_rows));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_tailscale_lan_presets_masked_token_hosts_and_401_self_heal_banner() {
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
                lease_role_label: "节点 local_president".into(),
                tailscale_host: "100.88.14.39".into(),
                lan_host: "192.168.31.46".into(),
                online: true,
                is_self: false,
            },
        ];

        let html = render_endpoint_account_chip(
            &conn,
            &hosts,
            Some(RemoteAuthIssueKind::Http401Unauthorized),
        );
        assert!(html.contains("远端访问令牌未授权 (401)"));
        assert!(html.contains("Tailscale"));
        assert!(html.contains("ha_liv••••••••c810"));
        assert!(html.contains("Mac Studio M3 Ultra"));
        assert!(html.contains("进入远端设置"));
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
        let local_pos = html.find("本机手机").expect("missing local label");
        let ts_pos = html.find("Tailscale").expect("missing remote preset");
        assert!(local_pos < ts_pos, "local phone entry should appear before remote presets");
        assert!(html.contains(r#"data-conn-raw="http://127.0.0.1:10086""#));
        assert!(html.contains("android:local:restart_daemon"));
        assert!(html.contains("android:local:open_permission_setup"));
        assert!(html.contains("100.88.14.22:10086"));
        assert!(html.contains("LAN 192.168.31.18"));
    }
}
