//! Tier-1 Shared Micro-Chip `MC10 EndpointAccountChip` (`O01 + O02 + O03 + O05 + O06`).
//!
//! Renders Layer 1 (`1. App 端 · 连接与账号`) across both the in-app Global System Settings
//! drawer (`C7`) and the mobile/desktop Cold-Start Offline Connection Bootstrap:
//! - 4 connection line presets (`Tailscale 组网 IP`, `局域网本地 IP`, `ZTerm 跨机中继`, `本机回环`)
//!   with bespoke `net_*` planar icons & green/red status dots;
//! - Custom IP/port & masked/unmasked `Bearer Token` input fields + 1-tap connectivity probe;
//! - 401/403/SSO HTML redirect self-healing banner (`O03 REMOTE_AUTH_ISSUE_TABLE`);
//! - ZTerm unified account switcher & discovered remote host switcher (`Mac Studio` / `Acer Windows`).

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, lookup_remote_auth_issue_meta, ui_l0_dom_projection, ui_l0_view_guard,
    ClientConnectionState, ConnProfileKind, RemoteAuthIssueKind, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub struct EndpointAccountReq<'a> {
    pub conn: &'a ClientConnectionState,
    pub hosts: &'a [DiscoveredHostNode],
    pub active_auth_issue: Option<RemoteAuthIssueKind>,
}
#[derive(Clone, Copy)]
pub struct ValidatedEndpointAccountReq<'a> {
    conn: &'a ClientConnectionState,
    hosts: &'a [DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
}

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for EndpointAccountReq<'a> {
    type Output = ValidatedEndpointAccountReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedEndpointAccountReq {
            conn: req.conn,
            hosts: req.hosts,
            active_auth_issue: req.active_auth_issue,
        })
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedEndpointAccountReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_endpoint_account_chip(
            req.conn,
            req.hosts,
            req.active_auth_issue,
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
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredHostNode {
    pub host_id: String,
    pub display_name: String,
    pub lease_role_label: String,
    pub tailscale_host: String,
    pub lan_host: String,
    pub online: bool,
}

pub fn render_endpoint_account_chip(
    conn: &ClientConnectionState,
    hosts: &[DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
) -> String {
    ui_v2_endpoint_account_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            EndpointAccountReq {
                conn,
                hosts,
                active_auth_issue,
            },
        )
        .unwrap_or_default()
}

fn emit_endpoint_account_chip(
    conn: &ClientConnectionState,
    hosts: &[DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
) -> String {
    let active_host = hosts
        .iter()
        .find(|h| h.host_id == conn.connected_host_id)
        .or_else(|| hosts.first());

    let mut presets: Vec<(ConnProfileKind, String, &str)> = Vec::new();
    if let Some(host) = active_host {
        presets.push((
            ConnProfileKind::Tailscale,
            format!("{}:10086", host.tailscale_host),
            "未探活",
        ));
        presets.push((
            ConnProfileKind::Lan,
            format!("{}:10086", host.lan_host),
            "未探活",
        ));
    }
    if !conn.connected_host_id.trim().is_empty() {
        presets.push((
            ConnProfileKind::Relay,
            format!("relay.zterm.internal/{}", conn.connected_host_id),
            "未探活",
        ));
    }
    presets.push((
        ConnProfileKind::Localhost,
        "127.0.0.1:10086".to_string(),
        "未探活",
    ));

    let latency_text = conn
        .last_probe_latency_ms
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_else(|| "待探活".to_string());

    let mut out = String::with_capacity(3200);
    if let Some(issue_kind) = active_auth_issue {
        let meta = lookup_remote_auth_issue_meta(issue_kind);
        out.push_str(&format!(
            r#"<div class="context-notice-pill" style="flex-direction:column;align-items:flex-start;gap:4px;"><div>{}</div><div style="font-size:11.5px;color:var(--text-2);">{}</div></div>"#,
            render_dot_label(meta.dot, meta.title, true),
            escape_html(meta.guidance)
        ));
    }

    out.push_str(&format!(
        r#"<div class="settings-sec-label"><span>连接线路与守护进程地址（ha.daemonBaseUrl）</span><span>{}</span></div>"#,
        render_dot_label(conn.status_dot(), &latency_text, false)
    ));

    out.push_str(r#"<div class="group-box">"#);
    for (kind, host_spec, est_lat) in presets {
        let is_active = conn.profile == kind;
        let dot = if is_active {
            if conn.last_probe_ok == Some(false) {
                DotSemantic::Abnormal
            } else {
                DotSemantic::Normal
            }
        } else {
            DotSemantic::None
        };
        let right_txt = if is_active { "正常连接" } else { est_lat };
        out.push_str(&format!(
            r#"<button type="button" class="group-item" data-pick-conn="{:?}" data-conn-raw="{}"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:{};color:{};">{}</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;font-family:var(--mono);">{}</div></div></div><span style="font-size:11.5px;color:{};flex-shrink:0;">{}</span></button>"#,
            kind,
            escape_html(&host_spec),
            render_icon_svg(kind.icon(), 18, dot),
            if is_active { "650" } else { "500" },
            if is_active { "#ffffff" } else { "#d6d6d6" },
            escape_html(kind.label()),
            escape_html(&host_spec),
            if is_active { "#ffffff;font-weight:600" } else { "var(--text-3)" },
            escape_html(right_txt)
        ));
    }

    let health_label = match conn.last_probe_ok {
        Some(false) => render_dot_label(DotSemantic::Abnormal, "连接异常 · 请核对 IP 或令牌", true),
        Some(true) => render_dot_label(DotSemantic::Normal, "401/403 与网关重定向自检通过", true),
        None => render_dot_label(DotSemantic::None, "尚未探活", false),
    };

    out.push_str(&format!(
        r#"<div class="mono-field-row"><div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--text-2);"><span>自定义 IP / 端口地址</span><span>支持 Tailscale / 局域网 / 域名</span></div><input type="text" class="mono-input" id="input-daemon-url" value="{}" autocomplete="off" /></div><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;font-size:11.5px;color:var(--text-2);"><span>远端访问令牌（Bearer Token）</span><button type="button" class="text-link-mini" data-ui-act="toggle-token-vis" style="color:#d6d6d6;">{}</button></div><input type="text" class="mono-input" id="input-daemon-token" value="{}" autocomplete="off" /><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-top:4px;"><span style="font-size:11px;color:var(--text-3);">{health_label}</span><button type="button" class="mini-pill-action" data-ui-act="save-probe-conn" style="background:#ffffff;color:#000000;font-weight:650;">保存并探活</button></div></div></div>"#,
        escape_html(&conn.active_url),
        if conn.token_masked { "显示明文" } else { "隐藏" },
        escape_html(&conn.display_token())
    ));

    let online_cnt = hosts.iter().filter(|h| h.online).count();
    out.push_str(&format!(
        r#"<div class="settings-sec-label"><span>App 登录账号与远端主机切换（ZTerm 身份）</span><span>在线 {}/{}</span></div>"#,
        online_cnt,
        hosts.len()
    ));

    let mut account_rows = vec![PlanarGroupRow::interactive(
        Some((IconId::SysAccount, DotSemantic::Normal)),
        format!(
            "登录账号：{}",
            if conn.account_handle.is_empty() {
                "未登录"
            } else {
                &conn.account_handle
            }
        ),
        Some("ZTerm 统一认证正常 · 点击切换账号".to_string()),
        "切换 ›",
        "data-ui-act",
        "switch-account",
    )];

    for h in hosts {
        let is_cur = h.host_id == conn.connected_host_id;
        let dot = if !h.online {
            DotSemantic::Abnormal
        } else if is_cur {
            DotSemantic::Normal
        } else {
            DotSemantic::None
        };
        account_rows.push(PlanarGroupRow::interactive(
            Some((IconId::SysHost, dot)),
            format!("{}（{}）", h.display_name, h.lease_role_label),
            Some(format!("Tailscale {} · LAN {}", h.tailscale_host, h.lan_host)),
            if is_cur { "已连接" } else { "切到此机" },
            "data-pick-host",
            h.host_id.clone(),
        ));
    }
    out.push_str(&render_planar_group_box(&account_rows));

    let footer_rows = vec![
        PlanarGroupRow::interactive(
            None,
            "App 客户端版本检查",
            None,
            "v0.2.0-wasm · 检查更新 ›",
            "data-ui-act",
            "client-check-update",
        ),
        PlanarGroupRow::interactive(
            Some((IconId::SysProvider, DotSemantic::Normal)),
            "管理当前所连远端服务器（Provider / QQBot / OTA）",
            None,
            "进入远端设置 →",
            "data-s-layer",
            "server",
        ),
    ];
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
            },
            DiscoveredHostNode {
                host_id: "win-acer".into(),
                display_name: "Acer Swift Windows".into(),
                lease_role_label: "节点 local_president".into(),
                tailscale_host: "100.88.14.39".into(),
                lan_host: "192.168.31.46".into(),
                online: true,
            },
        ];

        let html = render_endpoint_account_chip(
            &conn,
            &hosts,
            Some(RemoteAuthIssueKind::Http401Unauthorized),
        );
        assert!(html.contains("远端访问令牌未授权 (401)"));
        assert!(html.contains("Tailscale 组网 IP"));
        assert!(html.contains("ha_liv••••••••c810"));
        assert!(html.contains("Mac Studio M3 Ultra"));
        assert!(html.contains("进入远端设置"));
    }
}
