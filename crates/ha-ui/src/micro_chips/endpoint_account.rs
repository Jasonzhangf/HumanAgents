//! Tier-1 Shared Micro-Chip `MC10 EndpointAccountChip` (`O01 + O02 + O03 + O05 + O06 + MC12`).

// @chip:circuit-pure

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::micro_chips::section_fold::{render_sec_label, render_sec_label_raw};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, is_android_local_host_mode, is_remote_ui_only_client,
    lookup_remote_auth_issue_meta, supports_client_app_ota, ui_l0_dom_projection,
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
    let lan_present = !is_loopback_or_empty_host(&h.lan_host);
    let tailscale_present = !is_loopback_or_empty_host(&h.tailscale_host)
        && h.tailscale_host.trim() != h.lan_host.trim();
    let parts: Vec<String> = [
        lan_present.then(|| format!("LAN {}", h.lan_host.trim())),
        tailscale_present.then(|| format!("Tailscale {}", h.tailscale_host.trim())),
    ]
    .into_iter()
    .flatten()
    .collect();
    let fallback = mux::mux2_owned(
        h.is_self,
        "本机内核（尚未获取局域网 IP）".to_string(),
        "经 ZTerm 账号中继可达".to_string(),
    );
    mux::mux2_owned(parts.is_empty(), fallback, parts.join(" · "))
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
        r#"<div class="mono-field-row"><div style="display:flex;justify-content:space-between;font-size:11.5px;color:var(--text-2);"><span>自定义 IP / 端口地址</span><span>支持 Tailscale / 局域网 / 域名</span></div><input type="text" class="mono-input" id="input-daemon-url" value="{}" autocomplete="off" /></div><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;font-size:11.5px;color:var(--text-2);"><span>访问令牌</span><button type="button" class="text-link-mini" data-ui-act="toggle-token-vis" style="color:var(--text);">{}</button></div><input type="text" class="mono-input" id="input-daemon-token" value="{}" autocomplete="off" /><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-top:4px;"><span style="font-size:11px;color:var(--text-3);">{health_label}</span><button type="button" class="mini-pill-action" data-ui-act="save-probe-conn" style="background:var(--text);color:var(--bg);font-weight:650;">保存并探活</button></div></div>"#,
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

fn emit_android_local_host_body(
    conn: &ClientConnectionState,
    hosts: &[DiscoveredHostNode],
    active_auth_issue: Option<RemoteAuthIssueKind>,
    manual_fields_html: &str,
    app_version_name: Option<&str>,
) -> String {
    let latency_text = conn
        .last_probe_latency_ms
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_else(|| "待探活".to_string());
    let mut out = String::new();
    let local_name = hosts
        .iter()
        .find(|h| h.is_self)
        .map(|h| h.display_name.as_str())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("localhost"))
        .unwrap_or("本机手机");
    let connected_is_local = conn.profile == ConnProfileKind::Localhost
        || hosts
            .iter()
            .find(|h| h.host_id == conn.connected_host_id)
            .is_some_and(|h| h.is_self);
    let remote_hosts: Vec<&DiscoveredHostNode> = hosts.iter().filter(|h| !h.is_self).collect();
    let remote_online = remote_hosts.iter().filter(|h| h.online).count();

    out.push_str(&render_sec_label_raw(
        "运行模式（本机 / 远端）",
        &render_dot_label(conn.status_dot(), &latency_text, false),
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
        r#"<button type="button" class="group-item" data-pick-conn="{:?}" data-conn-raw="http://127.0.0.1:10086"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:{};color:var(--text);">本机独立运行 · {}</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;font-family:var(--mono);">http://127.0.0.1:10086</div></div></div><span style="font-size:11.5px;color:{};flex-shrink:0;">{}</span></button>"#,
        ConnProfileKind::Localhost,
        render_icon_svg(ConnProfileKind::Localhost.icon(), 18, local_dot),
        mux::mux2(connected_is_local, "650", "500"),
        escape_html(local_name),
        mux::mux2(connected_is_local, "var(--text);font-weight:600", "var(--text-3)"),
        escape_html(local_badge),
    );

    let mut mode_rows_html = local_row;
    let connected_remote = hosts
        .iter()
        .find(|h| h.host_id == conn.connected_host_id)
        .filter(|_| !connected_is_local);
    connected_remote.into_iter().for_each(|host| {
        let remote_presets: Vec<(ConnProfileKind, String, String, &str)> = [
            (!is_loopback_or_empty_host(&host.tailscale_host)).then(|| {
                (
                    ConnProfileKind::Tailscale,
                    format!("{} · Tailscale", host.display_name),
                    format!("{}:10086", host.tailscale_host.trim()),
                    "Tailscale",
                )
            }),
            (!is_loopback_or_empty_host(&host.lan_host)).then(|| {
                (
                    ConnProfileKind::Lan,
                    format!("{} · LAN", host.display_name),
                    format!("{}:10086", host.lan_host.trim()),
                    "局域网",
                )
            }),
            (!host.host_id.trim().is_empty()
                && !host.host_id.eq_ignore_ascii_case("localhost"))
                .then(|| {
                    (
                        ConnProfileKind::Relay,
                        format!("{} · ZTerm 中继", host.display_name),
                        format!("https://relay.codewhisper.cc:18443/relay/{}", host.host_id),
                        "中继",
                    )
                }),
        ]
        .into_iter()
        .flatten()
        .collect();
        for (kind, preset_title, host_spec, est_lat) in remote_presets {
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
            let right_txt = mux::mux2(is_active, "当前连接", est_lat);
            mode_rows_html.push_str(&format!(
                r#"<button type="button" class="group-item" data-pick-conn="{:?}" data-conn-raw="{}"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:{};color:var(--text);">{}</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;font-family:var(--mono);">{}</div></div></div><span style="font-size:11.5px;color:{};flex-shrink:0;">{}</span></button>"#,
                kind,
                escape_html(&host_spec),
                render_icon_svg(kind.icon(), 18, dot),
                mux::mux2(is_active, "650", "500"),
                escape_html(&preset_title),
                escape_html(&host_spec),
                mux::mux2(is_active, "var(--text);font-weight:600", "var(--text-3)"),
                escape_html(right_txt),
            ));
        }
    });
    out.push_str(&format!(r#"<div class="group-box">{mode_rows_html}</div>"#));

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
            title: "配置远端 Provider 与模型".to_string(),
            subtitle: Some("编辑当前所连远端机器的模型连接池与路由".to_string()),
            trailing_text: Some("去配置 Provider →".to_string()),
            trailing_dot: DotSemantic::None,
            action_attr: Some(("data-server-tab".to_string(), "providers".to_string())),
            highlighted: true,
        },
    );
    out.push_str(&render_planar_group_box(&[cta_row]));

    let mut remote_rows_html = String::new();
    for h in &remote_hosts {
        let is_cur = h.host_id == conn.connected_host_id;
        let dot = mux::mux2(
            !h.online,
            DotSemantic::Abnormal,
            mux::mux2(is_cur, DotSemantic::Normal, DotSemantic::None),
        );
        let right_txt = mux::mux2(is_cur, "当前连接", "切到此机");
        remote_rows_html.push_str(&format!(
            r#"<button type="button" class="group-item" data-pick-host="{}"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-weight:{};color:var(--text);">[远端] {}（{}）</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;font-family:var(--mono);">{}</div></div></div><span style="font-size:11.5px;color:{};flex-shrink:0;">{}</span></button>"#,
            escape_html(&h.host_id),
            render_icon_svg(IconId::SysHost, 18, dot),
            mux::mux2(is_cur, "650", "500"),
            escape_html(&h.display_name),
            escape_html(&h.lease_role_label),
            escape_html(&format_host_endpoint_summary(h)),
            mux::mux2(is_cur, "var(--text);font-weight:600", "var(--text-3)"),
            escape_html(right_txt),
        ));
    }
    let no_remote_rows = remote_rows_html.is_empty();
    remote_rows_html.push_str(mux::mux2(
        no_remote_rows,
        r#"<div class="mono-field-row" style="font-size:11.5px;color:var(--text-3);">暂未发现远端机器，可在下方登录 ZTerm 或手动填地址</div>"#,
        "",
    ));

    let open_attr = mux::mux2(active_auth_issue.is_some(), " open", "");
    let local_details_html = format!(
        r#"<details class="group-box" style="margin-top:8px;"{open_attr}><summary style="cursor:pointer;padding:10px 12px;font-size:12px;color:var(--text-2);font-weight:500;">切换到远端机器（在线 {remote_online}/{}）</summary>{remote_rows_html}{manual_fields_html}</details>"#,
        remote_hosts.len(),
    );
    let manual_open = mux::mux2(
        active_auth_issue.is_some() || conn.last_probe_ok == Some(false),
        " open",
        "",
    );
    let remote_details_html = format!(
        r#"{}<div class="group-box">{remote_rows_html}</div><details class="group-box" style="margin-top:8px;"{manual_open}><summary style="cursor:pointer;padding:10px 12px;font-size:12px;color:var(--text-2);font-weight:500;">手动输入地址与访问令牌（高级）</summary>{manual_fields_html}</details>"#,
        render_sec_label(
            "远端机器列表",
            &format!("在线 {remote_online}/{}", remote_hosts.len()),
        ),
    );
    out.push_str(&mux::mux2_owned(
        connected_is_local,
        local_details_html,
        remote_details_html,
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
    let show_app_ota = bootstrap.is_some_and(supports_client_app_ota);
    let app_version_name = bootstrap.and_then(|b| b.app_version_name.as_deref());
    let latency_text = conn
        .last_probe_latency_ms
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_else(|| "待探活".to_string());
    let mut out = String::new();

    let active_host = hosts
        .iter()
        .find(|h| h.host_id == conn.connected_host_id)
        .or_else(|| hosts.first());

    let mut presets: Vec<(ConnProfileKind, String, String, &str)> = Vec::new();
    active_host.into_iter().for_each(|host| {
        presets.extend(
            [
                (!is_loopback_or_empty_host(&host.tailscale_host)).then(|| {
                    (
                        ConnProfileKind::Tailscale,
                        format!("{} · Tailscale", host.display_name),
                        format!("{}:10086", host.tailscale_host.trim()),
                        "Tailscale",
                    )
                }),
                (!is_loopback_or_empty_host(&host.lan_host)).then(|| {
                    (
                        ConnProfileKind::Lan,
                        format!("{} · LAN", host.display_name),
                        format!("{}:10086", host.lan_host.trim()),
                        "局域网",
                    )
                }),
            ]
            .into_iter()
            .flatten(),
        );
    });
    presets.extend(
        (!conn.connected_host_id.trim().is_empty()
            && !conn.connected_host_id.eq_ignore_ascii_case("localhost"))
        .then(|| {
            (
                ConnProfileKind::Relay,
                ConnProfileKind::Relay.label().to_string(),
                format!("https://relay.codewhisper.cc:18443/relay/{}", conn.connected_host_id),
                "中继",
            )
        }),
    );
    presets.extend((!remote_only).then(|| {
        (
            ConnProfileKind::Localhost,
            ConnProfileKind::Localhost.label().to_string(),
            "127.0.0.1:10086".to_string(),
            "本机",
        )
    }));

    out.push_str(&render_sec_label_raw(
        mux::mux2(remote_only, "选择远端节点", "选择当前机器（本机 / 远端）"),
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
        let right_txt = mux::mux2(is_active, "当前连接", est_lat);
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
    out.push_str("</div>");

    let manual_open = mux::mux2(
        active_auth_issue.is_some() || conn.last_probe_ok == Some(false),
        " open",
        "",
    );
    out.push_str(&format!(
        r#"<details class="group-box" style="margin-top:8px;"{manual_open}><summary style="cursor:pointer;padding:10px 12px;font-size:12px;color:var(--text-2);font-weight:500;">手动输入地址与访问令牌（高级）</summary>{manual_fields_html}</details>"#,
    ));

    let online_cnt = hosts.iter().filter(|h| h.online).count();
    out.push_str(&render_sec_label(
        "远端机器列表与账号",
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
        Some("统一认证正常 · 点击切换账号".to_string()),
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
        let scope_tag = mux::mux2(h.is_self, mux::mux2(remote_only, "当前", "本机"), "远端");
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
    footer_rows.extend(show_app_ota.then(|| {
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
        mux::mux2(
            remote_only,
            "配置当前远端服务器（Provider 与模型）",
            "配置当前远端服务器（Provider / MCP / QQBot / OTA）",
        ),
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
            app_version_name: Some("v0.3.6-wasm".to_string()),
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
        assert!(html.contains("切换到远端机器（在线 1/1）"));
        assert!(html.contains("<details class=\"group-box\""));
        assert!(html.contains("Mac Studio"));
        assert!(html.contains("LAN 192.168.31.18"));
        assert!(!html.contains("本机手机 · LAN"));
        assert!(html.contains("v0.3.6-wasm"));

        // When connected to a remote host on Android, show remote presets and remote host list
        conn.connected_host_id = "mac-studio".into();
        conn.set_endpoint("http://100.88.14.22:10086").unwrap();
        let remote_html = render_endpoint_account_chip_with_bootstrap(&conn, &hosts, None, Some(&boot));
        assert!(remote_html.contains("切回本机"));
        assert!(remote_html.contains("配置远端 Provider 与模型"));
        assert!(remote_html.contains("100.88.14.22:10086"));
        assert!(remote_html.contains("远端机器列表"));
    }

    #[test]
    fn harmony_remote_only_hides_localhost_client_ota_and_local_host_badge() {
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
            app_version_name: Some("0.1.14".to_string()),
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
        assert!(html.contains("选择远端节点"));
        assert!(!html.contains("127.0.0.1:10086"));
        assert!(!html.contains("client-check-update"));
        assert!(!html.contains("App 客户端版本检查"));
        assert!(!html.contains("[本机]"));
        assert!(html.contains("[当前] Mac Studio"));
        assert!(html.contains("配置当前远端服务器（Provider 与模型）"));
        assert!(!html.contains("OTA"));
    }
}
