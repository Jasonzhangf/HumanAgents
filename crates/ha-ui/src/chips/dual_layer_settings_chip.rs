//! Tier-2 Composite Surface Chip `C7 DualLayerSettingsChip`
//! (`O12 UiCircuit2 + MC01..MC03 + MC09 + MC10`).
//!
//! Renders the permanent Top-Right (`⚙`) Global System Settings Drawer strictly split into 2 layers:
//! 1. `1. App 端 · 连接与账号` (`SettingsLayer::ClientConnectionAndAccount`)
//! 2. `2. 远端 · 服务器与 Provider` (`SettingsLayer::RemoteServerAndProviders`):
//!    - `providers`: Live Provider Pool + 1-click default switching + health probe + `Auditor` lock
//!    - `channels`: `0600` QQ Bot gateway + Pairing Code generator + ZTerm `/acp` proxy
//!    - `safety`: macOS TCC + Workspace write fence + Local Machine Password Security Vault (`0600`)
//!    - `ota`: Non-violent Staged OTA status + LKG dual-backup rollback

use crate::icons::{DotSemantic, IconId};
use crate::micro_chips::{
    render_endpoint_account_chip, render_pill_tab_strip, render_planar_group_box,
    render_provider_model_picker, render_two_tier_switcher, PlanarGroupRow, TabOption,
};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, SettingsLayer, UiL0DomProjection,
    UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use crate::store::UiV2AppStore;

const SERVER_SUB_TABS: &[TabOption<'static>] = &[
    TabOption {
        key: "providers",
        label: "Provider 与模型池",
    },
    TabOption {
        key: "channels",
        label: "QQ Bot 网关",
    },
    TabOption {
        key: "safety",
        label: "权限与密码保险箱",
    },
    TabOption {
        key: "ota",
        label: "无感 OTA 与回滚",
    },
];

pub struct SettingsViewModel<'a> {
    pub store: &'a UiV2AppStore,
    pub layer: SettingsLayer,
}

fn project_settings_vm(store: &UiV2AppStore) -> Result<SettingsViewModel<'_>, String> {
    Ok(SettingsViewModel {
        store,
        layer: store.drawer.settings_layer,
    })
}

fn emit_settings_html(vm: SettingsViewModel<'_>) -> Result<String, String> {
    let store = vm.store;
    let active_tier_key = match vm.layer {
        SettingsLayer::ClientConnectionAndAccount => "client",
        SettingsLayer::RemoteServerAndProviders => "server",
    };

    let mut out = String::with_capacity(5600);
    out.push_str(&render_two_tier_switcher(
        "data-s-layer",
        TabOption {
            key: "client",
            label: "1. App 端 · 连接与账号",
        },
        TabOption {
            key: "server",
            label: "2. 远端 · 服务器与 Provider",
        },
        active_tier_key,
    ));

    match vm.layer {
        SettingsLayer::ClientConnectionAndAccount => {
            out.push_str(&render_endpoint_account_chip(
                &store.conn,
                &store.hosts,
                store.auth_issue,
            ));
        }
        SettingsLayer::RemoteServerAndProviders => {
            let sub = if SERVER_SUB_TABS
                .iter()
                .any(|t| t.key == store.drawer.settings_server_tab)
            {
                store.drawer.settings_server_tab.as_str()
            } else {
                "providers"
            };
            out.push_str(&format!(
                r#"<div style="margin:10px 0;">{}</div>"#,
                render_pill_tab_strip("data-server-tab", SERVER_SUB_TABS, sub)
            ));

            let host_name = store
                .hosts
                .iter()
                .find(|h| h.host_id == store.conn.connected_host_id)
                .map(|h| h.display_name.as_str())
                .unwrap_or(&store.conn.connected_host_id);
            out.push_str(&format!(
                r#"<div class="settings-sec-label"><span>当前所连远端服务器：{}</span><span>{}</span></div>"#,
                escape_html(host_name),
                escape_html(&store.remote_flags.active_daemon_version)
            ));

            match sub {
                "providers" => {
                    out.push_str(&render_provider_model_picker(
                        &store.provider_model,
                        true,
                        true,
                    ));
                    if !store.provider_pool.is_empty() {
                        out.push_str(
                            r#"<div class="settings-sec-label"><span>已配置 Provider 池（点击一键设为默认路由）</span><span>Pool</span></div>"#,
                        );
                        let mut pool_rows: Vec<PlanarGroupRow> = store
                            .provider_pool
                            .iter()
                            .map(|p| {
                                let is_cur = p.label == store.provider_model.active_provider
                                    || p.id == store.provider_model.active_provider;
                                let first_m = p.models.first().map(String::as_str).unwrap_or("默认模型");
                                PlanarGroupRow {
                                    leading_icon: Some((
                                        IconId::SysProvider,
                                        if p.healthy {
                                            DotSemantic::Normal
                                        } else {
                                            DotSemantic::Abnormal
                                        },
                                    )),
                                    title: format!("{} ({})", p.label, p.id),
                                    subtitle: Some(format!("{first_m} · {}", p.quota_note)),
                                    trailing_text: Some(
                                        if is_cur { "当前默认" } else { "设为默认 ›" }.into(),
                                    ),
                                    trailing_dot: DotSemantic::None,
                                    action_attr: Some((
                                        "data-bop".into(),
                                        format!("provider:{}:set_defaults", p.id),
                                    )),
                                    highlighted: is_cur,
                                }
                            })
                            .collect();
                        pool_rows.push(PlanarGroupRow::interactive(
                            Some((IconId::ActRerun, DotSemantic::Normal)),
                            "立即执行全部 Provider 最小请求探活",
                            Some("检测各节点延迟与熔断恢复状态".into()),
                            "探活 ›",
                            "data-bop",
                            "provider:all:health_probe",
                        ));
                        out.push_str(&render_planar_group_box(&pool_rows));
                    }
                }
                "channels" => {
                    let qq_rows = vec![
                        PlanarGroupRow {
                            leading_icon: Some((
                                IconId::SysQqbot,
                                if store.remote_flags.qq_gateway_on {
                                    DotSemantic::Normal
                                } else {
                                    DotSemantic::Abnormal
                                },
                            )),
                            title: "QQ Bot 双向指令网关".into(),
                            subtitle: Some("凭据权限 0600 落盘隔离 · 零明文回显".into()),
                            trailing_text: Some(
                                if store.remote_flags.qq_gateway_on {
                                    "在线正常 · 停用"
                                } else {
                                    "已停用 · 启动"
                                }
                                .into(),
                            ),
                            trailing_dot: if store.remote_flags.qq_gateway_on {
                                DotSemantic::Normal
                            } else {
                                DotSemantic::Abnormal
                            },
                            action_attr: Some(("data-remote-flag".into(), "qq_gateway".into())),
                            highlighted: false,
                        },
                        PlanarGroupRow::interactive(
                            Some((IconId::SysQqbot, DotSemantic::Normal)),
                            "生成 QQ Bot 一次性绑定配对码",
                            Some("用于在 QQ 机器人私聊中绑定当前总控身份".into()),
                            "生成 ›",
                            "data-bop",
                            "qqbot:global:pair_code",
                        ),
                        PlanarGroupRow::static_kv(
                            "跨机 ZTerm 隧道代理 (/acp)",
                            "协议 v1 已就绪",
                            DotSemantic::Normal,
                        ),
                    ];
                    out.push_str(&render_planar_group_box(&qq_rows));
                }
                "safety" => {
                    let mut safety_rows = Vec::new();
                    if store.daemon_permissions.is_empty() {
                        let pending_text = if store.live_sync_enabled {
                            "正在读取实时权限..."
                        } else {
                            "未连接守护进程"
                        };
                        safety_rows.push(PlanarGroupRow::static_kv(
                            "宿主机系统权限探测 (daemon.permissions)",
                            pending_text,
                            DotSemantic::None,
                        ));
                    } else {
                        for perm in &store.daemon_permissions {
                            let granted = perm.status == "granted" || perm.status == "not_applicable";
                            let dot = if perm.needs_restart || (!granted && perm.required) {
                                DotSemantic::Abnormal
                            } else if granted {
                                DotSemantic::Normal
                            } else {
                                DotSemantic::None
                            };
                            let subtitle = if !perm.reason.is_empty() {
                                Some(perm.reason.clone())
                            } else {
                                None
                            };
                            if perm.needs_restart {
                                safety_rows.push(PlanarGroupRow::interactive(
                                    Some((IconId::ToolGuard, DotSemantic::Abnormal)),
                                    perm.name.clone(),
                                    subtitle,
                                    "需重启生效 ›",
                                    "data-bop",
                                    "daemon:local:restart",
                                ));
                            } else if !granted && perm.can_activate {
                                safety_rows.push(PlanarGroupRow::interactive(
                                    Some((IconId::ToolGuard, dot)),
                                    perm.name.clone(),
                                    subtitle,
                                    "请求授权 ›",
                                    "data-bop",
                                    format!("daemon:{}:permission_activate", perm.id),
                                ));
                            } else {
                                let label = if perm.status == "granted" {
                                    "已授权"
                                } else if perm.status == "not_applicable" {
                                    "免授权"
                                } else {
                                    "未授权"
                                };
                                safety_rows.push(PlanarGroupRow {
                                    leading_icon: Some((IconId::ToolGuard, dot)),
                                    title: perm.name.clone(),
                                    subtitle,
                                    trailing_text: Some(label.into()),
                                    trailing_dot: dot,
                                    action_attr: None,
                                    highlighted: false,
                                });
                            }
                        }
                        if store.daemon_permissions_any_needs_restart {
                            safety_rows.push(PlanarGroupRow::interactive(
                                Some((IconId::ActRerun, DotSemantic::Abnormal)),
                                "重启守护进程以应用最新系统权限",
                                Some("触发无损冻结并自重启 (daemon.restart)".into()),
                                "立即重启 ›",
                                "data-bop",
                                "daemon:local:restart",
                            ));
                        }
                    }
                    safety_rows.push(PlanarGroupRow {
                        leading_icon: Some((
                            IconId::ToolGuard,
                            if store.remote_flags.sandbox_fence_on {
                                DotSemantic::Normal
                            } else {
                                DotSemantic::Abnormal
                            },
                        )),
                        title: "破坏性命令与系统目录写守卫 (/api/safety-guard)".into(),
                        subtitle: Some("拦截高危删除与受保护系统/凭据目录改写".into()),
                        trailing_text: Some(
                            if store.remote_flags.sandbox_fence_on {
                                "强制保护中"
                            } else {
                                "已放宽"
                            }
                            .into(),
                        ),
                        trailing_dot: if store.remote_flags.sandbox_fence_on {
                            DotSemantic::Normal
                        } else {
                            DotSemantic::Abnormal
                        },
                        action_attr: Some(("data-remote-flag".into(), "sandbox_fence".into())),
                        highlighted: false,
                    });
                    out.push_str(&render_planar_group_box(&safety_rows));

                    out.push_str(&format!(
                        r#"<div class="settings-sec-label"><span>本地机器密码保险箱（0600 隔离 · 已存 {} 台）</span><span>Vault</span></div>"#,
                        store.vault_entries.len()
                    ));
                    if !store.vault_entries.is_empty() {
                        let v_rows: Vec<PlanarGroupRow> = store
                            .vault_entries
                            .iter()
                            .map(|v| {
                                PlanarGroupRow::interactive(
                                    Some((IconId::ToolGuard, DotSemantic::Normal)),
                                    format!("{} ({})", v.label, v.device_key),
                                    Some(v.badges.clone()),
                                    "删除 ×",
                                    "data-bop",
                                    format!("vault:{}:delete", v.device_key),
                                )
                            })
                            .collect();
                        out.push_str(&render_planar_group_box(&v_rows));
                    }
                    out.push_str(
                        r#"<div class="group-box"><div class="mono-field-row"><div style="font-size:11.5px;color:var(--text-2);">新增/更新机器 sudo & SSH 凭证（仅存本机 ~/.humanagent/security/machine-vault.json）</div><div style="display:flex;gap:6px;margin-top:6px;"><input type="text" id="input-vault-dev" class="mono-input" style="margin-top:0;flex:1;" placeholder="机器标识 (如 hk-vps)" autocomplete="off" /><input type="text" id="input-vault-user" class="mono-input" style="margin-top:0;flex:1;" placeholder="账号 (如 root)" autocomplete="off" /></div><div style="display:flex;gap:6px;margin-top:6px;"><input type="password" id="input-vault-pw" class="mono-input" style="margin-top:0;flex:1;" placeholder="sudo / SSH 密码（绝不回传明文）" autocomplete="new-password" /><button type="button" class="mini-pill-action" data-bop-form="vault-save" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">保存保险箱</button></div></div></div>"#,
                    );
                }
                "ota" => {
                    let staged_label = store
                        .remote_flags
                        .ota_staged_version
                        .as_deref()
                        .unwrap_or("无待切换版本");
                    let has_staged = store.remote_flags.ota_staged_version.is_some();
                    let ota_rows = vec![
                        PlanarGroupRow::static_kv(
                            "当前运行守护进程版本",
                            store.remote_flags.active_daemon_version.clone(),
                            DotSemantic::Normal,
                        ),
                        PlanarGroupRow {
                            leading_icon: Some((
                                IconId::SysOta,
                                if has_staged {
                                    DotSemantic::Normal
                                } else {
                                    DotSemantic::None
                                },
                            )),
                            title: format!("待生效热更新包：{staged_label}"),
                            subtitle: Some("无暴力重启 · 确认后原子切换并重启守护进程".into()),
                            trailing_text: Some(
                                if has_staged {
                                    "确认更新重启 ›"
                                } else {
                                    "已是最新"
                                }
                                .into(),
                            ),
                            trailing_dot: DotSemantic::None,
                            action_attr: if has_staged {
                                Some(("data-remote-flag".into(), "apply_ota".into()))
                            } else {
                                None
                            },
                            highlighted: has_staged,
                        },
                        PlanarGroupRow::static_kv(
                            format!("LKG 双备份灾备 ({})", store.remote_flags.lkg_backup_version),
                            "CLI: humanagent-rs daemon rollback",
                            DotSemantic::Normal,
                        ),
                    ];
                    out.push_str(&render_planar_group_box(&ota_rows));
                }
                _ => {}
            }
        }
    }

    Ok(out)
}

#[derive(Clone, Copy)]
pub struct DualLayerSettingsReq<'a>(pub &'a UiV2AppStore);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for DualLayerSettingsReq<'a> {
    type Output = SettingsViewModel<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        project_settings_vm(req.0)
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for SettingsViewModel<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, vm: Self) -> Result<String, String> {
        emit_settings_html(vm)
    }
}

#[compile_chips(typed)]
pub fn ui_v2_dual_layer_settings_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, DualLayerSettingsReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2DualLayerSettingsCircuit",
        "ui_v2_store_ref",
        "dual_settings_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "ui_v2_store_ref",
                "dual_settings_vm",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "dual_settings_vm",
                "dual_settings_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

pub fn render_dual_layer_settings_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_dual_layer_settings_circuit()
        .run(&UI_V2_CHIP_POLICY_TABLE, DualLayerSettingsReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2Action;

    #[test]
    fn renders_both_client_connection_layer_and_remote_server_provider_ota_layer() {
        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(UiV2Action::SetSettingsLayer {
                layer: SettingsLayer::ClientConnectionAndAccount,
            })
            .unwrap();
        let client_html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(client_html.contains("1. App 端 · 连接与账号"));
        assert!(client_html.contains("Tailscale 组网 IP"));
        assert!(client_html.contains("登录账号：fanzhang"));

        store
            .apply_action(UiV2Action::SetSettingsLayer {
                layer: SettingsLayer::RemoteServerAndProviders,
            })
            .unwrap();
        let srv_providers = render_dual_layer_settings_chip(&store).unwrap();
        assert!(srv_providers.contains("独立审计槽位（锁定）"));

        for sub in ["channels", "safety", "ota"] {
            store
                .apply_action(UiV2Action::SetServerSettingsTab { tab: sub.into() })
                .unwrap();
            let sub_html = render_dual_layer_settings_chip(&store).unwrap();
            if sub == "safety" {
                assert!(sub_html.contains("本地机器密码保险箱"));
            }
            assert!(!sub_html.contains("3b82f6"));
        }
    }
}
