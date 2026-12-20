//! Tier-2 Composite Surface Chip `C7 DualLayerSettingsChip`
//! (`O12 UiCircuit2 + MC01..MC03 + MC09 + MC10`).
//!
//! Renders the permanent Top-Right (`⚙`) Global System Settings Drawer strictly split into 2 layers:
//! 1. `1. App 端 · 连接与账号` (`SettingsLayer::ClientConnectionAndAccount`):
//!    Reuses `MC10 EndpointAccountChip` (`Tailscale / 局域网 IP / ZTerm 中继 / 本机回环`,
//!    `Bearer Token` + `401/403` self-healing, ZTerm unified account & remote host switcher);
//! 2. `2. 远端 · 服务器与 Provider` (`SettingsLayer::RemoteServerAndProviders`):
//!    Reuses `MC09 ProviderModelPickerChip` (Provider pool + `Auditor` independent lock + `config.toml`),
//!    `0600` QQ Bot gateway, macOS TCC & workspace sandbox fence, Low-Power mode, and Non-Violent
//!    Staged OTA + Atomic LKG Dual-Backup Rollback.

use crate::icons::{DotSemantic, IconId};
use crate::micro_chips::{
    render_endpoint_account_chip, render_pill_tab_strip, render_planar_group_box,
    render_provider_model_picker, render_two_tier_switcher, PlanarGroupRow, TabOption,
};
use crate::ops::{escape_html, SettingsLayer};
use crate::store::UiV2AppStore;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

const SERVER_SUB_TABS: &[TabOption<'static>] = &[
    TabOption { key: "providers", label: "Provider 与模型池" },
    TabOption { key: "channels", label: "QQ Bot 网关" },
    TabOption { key: "safety", label: "权限与安全围栏" },
    TabOption { key: "ota", label: "无感 OTA 与回滚" },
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

    let mut out = String::with_capacity(4800);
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
                                    "在线正常"
                                } else {
                                    "已停用"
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
                        PlanarGroupRow::static_kv(
                            "跨机 ZTerm 隧道代理 (/acp)",
                            "协议 v1 已就绪",
                            DotSemantic::Normal,
                        ),
                    ];
                    out.push_str(&render_planar_group_box(&qq_rows));
                }
                "safety" => {
                    let safety_rows = vec![
                        PlanarGroupRow::static_kv(
                            "宿主机完全磁盘访问 (macOS TCC)",
                            "已授权",
                            DotSemantic::Normal,
                        ),
                        PlanarGroupRow::static_kv(
                            "辅助功能与视口采样权限",
                            "已授权",
                            DotSemantic::Normal,
                        ),
                        PlanarGroupRow {
                            leading_icon: Some((
                                IconId::ToolGuard,
                                if store.remote_flags.sandbox_fence_on {
                                    DotSemantic::Normal
                                } else {
                                    DotSemantic::Abnormal
                                },
                            )),
                            title: "工作区写围栏 (越界修改强制进审批收件箱)".into(),
                            subtitle: Some("防止 SubWorker 误改未授权宿主目录".into()),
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
                        },
                    ];
                    out.push_str(&render_planar_group_box(&safety_rows));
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
                            subtitle: Some("无暴力重启 · 等待活跃 Turn 归零后原子切换".into()),
                            trailing_text: Some(
                                if has_staged {
                                    "预约空闲切换 ›"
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
                        PlanarGroupRow::interactive(
                            Some((IconId::ActRerun, DotSemantic::Normal)),
                            format!(
                                "LKG 双备份原子回滚 ({})",
                                store.remote_flags.lkg_backup_version
                            ),
                            Some("启动自检失败或版本不兼容时一键秒退".into()),
                            "回滚 ›",
                            "data-remote-flag",
                            "rollback_lkg",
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

fn step_settings_layer(store: &UiV2AppStore, _req: ()) -> Result<SettingsLayer, String> {
    Ok(store.drawer.settings_layer)
}

fn step_settings_html(store: &UiV2AppStore, layer: SettingsLayer) -> Result<String, String> {
    let vm = project_settings_vm(store)?;
    emit_settings_html(SettingsViewModel {
        store: vm.store,
        layer,
    })
}

/// Netlist-registered `UiV2DualLayerSettingsCircuit` (`StaticChain::bind_chips`).
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn ui_v2_dual_layer_settings_circuit() -> impl CompositeChip<UiV2AppStore, (), String> {
    StaticChain::bind_chips(
        "UiV2DualLayerSettingsCircuit",
        "settings_drawer_req",
        "settings_drawer_html",
        [
            Chip::new(
                "C7ResolveSettingsLayer",
                "settings_drawer_req",
                "resolved_settings_layer",
                Effect::Pure,
                step_settings_layer,
            ),
            Chip::new(
                "C7EmitSettingsHtml",
                "resolved_settings_layer",
                "settings_drawer_html",
                Effect::Pure,
                step_settings_html,
            ),
        ],
    )
}

/// Renders `C7 DualLayerSettingsChip` via `UiV2DualLayerSettingsCircuit`.
pub fn render_dual_layer_settings_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_dual_layer_settings_circuit().run(store, ())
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
            assert!(!sub_html.contains("3b82f6"));
        }
    }
}
