//! Tier-2 Composite Surface Chip `C7 DualLayerSettingsChip`
//! (`O12 UiCircuit2 + MC01..MC03 + MC09 + MC10 + MC11`).
//!
//! Renders the permanent Top-Right (`⚙`) Global System Settings Drawer strictly split into 2 layers:
//! 1. `1. App 端 · 连接与账号` (`SettingsLayer::ClientConnectionAndAccount`)
//! 2. `2. 远端 · 服务器与 Provider` (`SettingsLayer::RemoteServerAndProviders`):
//!    - `providers`: Live Provider Pool + CRUD + 32k `maxTokens` + Model Discovery + OAuth + Role Routing (`disabled` / `on_failure`)
//!    - `mcp`: Full MCP server pool CRUD, probe, enable/disable & external candidate 1-click import (`MC11`)
//!    - `channels`: `0600` QQ Bot gateway + Pairing Code generator + ZTerm `/acp` proxy
//!    - `safety`: macOS TCC + Workspace write fence + Local Machine Password Security Vault (`0600`)
//!    - `ota`: Non-violent Staged OTA status + LKG dual-backup rollback

use crate::icons::{DotSemantic, IconId};
use crate::micro_chips::{
    render_chip_btn, render_dot_label, render_endpoint_account_chip, render_entity_action_card,
    render_form_field_card, render_mcp_picker_chip, render_pill_tab_strip, render_planar_group_box,
    render_provider_model_picker, render_sec_label, render_two_tier_switcher, ChipBtn,
    EntityCardSpec, FormControlSpec, FormFieldRowSpec, PlanarGroupRow, TabOption,
};
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, SettingsLayer, UiL0DomProjection,
    UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use crate::store::UiV2AppStore;
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

const SERVER_SUB_TABS: &[TabOption<'static>] = &[
    TabOption {
        key: "providers",
        label: "Provider 与角色路由",
    },
    TabOption {
        key: "mcp",
        label: "MCP 插件池",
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

const ROLE_SLOT_KEYS: &[(&str, &str)] = &[
    ("ceo", "CEO 全局总控"),
    ("explicit", "Explicit 交互主控"),
    ("implicit", "Implicit 隐式编排"),
    ("worker", "Worker 执行编队"),
    ("reviewer", "Reviewer 独立门禁"),
    ("auditor", "Auditor 深度审计"),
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

fn render_providers_sub_tab(store: &UiV2AppStore, out: &mut String) {
    out.push_str(&render_provider_model_picker(
        &store.provider_model,
        true,
        true,
    ));

    if store.provider_model.project_override_enabled
        && !store.active_project_id.is_empty()
        && store.active_project_id != "global"
    {
        let pid_esc = escape_html(&store.active_project_id);
        let clear_rows = vec![PlanarGroupRow::interactive(
            Some((IconId::ActRerun, DotSemantic::Normal)),
            format!("当前项目 `{}` 已开启独立模型覆盖", store.active_project_id),
            Some("点击清除项目级覆盖并恢复继承全局默认路由".into()),
            "清除项目覆盖 ›",
            "data-bop",
            format!("provider:{pid_esc}:clear_project_override"),
        )];
        out.push_str(&render_planar_group_box(&clear_rows));
    }

    if !store.provider_pool.is_empty() {
        out.push_str(&render_sec_label("已配置 Provider 池（默认切换 / 拉取模型 / OAuth / 删除）", "Pool"));
        for p in &store.provider_pool {
            let is_cur = p.id == store.default_provider_id || p.label == store.provider_model.active_provider || p.id == store.provider_model.active_provider;
            let dot = if p.healthy { DotSemantic::Normal } else { DotSemantic::Abnormal };
            let (op_def, op_disc, op_probe, op_del) = (
                format!("provider:{}:set_defaults", p.id),
                format!("provider:{}:discover_models", p.id),
                format!("provider:{}:probe", p.id),
                format!("provider:{}:delete", p.id),
            );
            let (op_oa_imp, op_oa_start, op_oa_disc) = (
                format!("provider:{}:oauth_import_local", p.id),
                format!("provider:{}:oauth_start", p.id),
                format!("provider:{}:oauth_disconnect", p.id),
            );
            let mut model_pills = String::new();
            for m in p.models.iter().take(10) {
                model_pills.push_str(&render_chip_btn(&ChipBtn::bop(m, &op_def, Some(m), is_cur && *m == store.provider_model.active_model)));
            }
            let extra_models = if model_pills.is_empty() {
                String::new()
            } else {
                format!(r#"<div style="display:flex;flex-wrap:wrap;gap:5px;margin-top:7px;">{model_pills}</div>"#)
            };
            let mut btns = vec![
                ChipBtn::bop(if is_cur { "当前默认 ✓" } else { "设为默认" }, &op_def, None, is_cur),
                ChipBtn::bop("拉取模型", &op_disc, Some(&p.kind), false),
                ChipBtn::bop("探针测试", &op_probe, Some(&p.kind), false),
            ];
            if p.kind.contains("oauth") {
                btns.push(ChipBtn::bop("导入本机凭证", &op_oa_imp, None, false));
                btns.push(ChipBtn::bop("浏览器 OAuth", &op_oa_start, None, false));
                btns.push(ChipBtn::bop("断开授权", &op_oa_disc, None, false));
            }
            btns.push(ChipBtn::bop("删除 ×", &op_del, None, false));
            let base_note = if p.base_url.is_empty() {
                format!("{} · max {}K", p.protocol, p.max_tokens / 1024)
            } else {
                format!("{} · {} · max {}K", p.protocol, p.base_url, p.max_tokens / 1024)
            };
            let title = format!("{} ({})", p.label, p.id);
            let right = render_dot_label(dot, &p.quota_note, false);
            out.push_str(&render_entity_action_card(&EntityCardSpec {
                title: &title,
                right_html: &right,
                subtitle: Some(&base_note),
                mono_subtitle: true,
                extra_html: &extra_models,
                btns: &btns,
            }));
        }
    }

    let probe_rows = vec![PlanarGroupRow::interactive(
        Some((IconId::ActRerun, DotSemantic::Normal)),
        "立即执行全部 Provider 最小请求探活",
        Some("检测各节点延迟与熔断恢复状态".into()),
        "全部探活 ›",
        "data-bop",
        "provider:all:health_probe",
    )];
    out.push_str(&render_planar_group_box(&probe_rows));

    let active_role_map = if store.provider_model.project_override_enabled
        && !store.active_project_id.is_empty()
        && store.active_project_id != "global"
    {
        store
            .project_provider_overrides
            .get(&store.active_project_id)
            .unwrap_or(&store.role_routing)
    } else {
        &store.role_routing
    };

    out.push_str(&render_sec_label("分角色模型路由与禁止回退策略 (subagentDefaults)", "Routing"));
    if !active_role_map.is_empty() {
        let role_rows: Vec<PlanarGroupRow> = ROLE_SLOT_KEYS
            .iter()
            .filter_map(|(rk, rlabel)| {
                let slot = active_role_map.get(*rk)?;
                if slot.provider.is_empty() && slot.model.is_empty() {
                    return None;
                }
                let fb_lbl = if slot.failover_strategy == "disabled" {
                    "禁止回退"
                } else {
                    "故障回退"
                };
                let right = if slot.model.is_empty() {
                    format!("{} · {fb_lbl}", slot.provider)
                } else {
                    format!("{} / {} · {fb_lbl}", slot.provider, slot.model)
                };
                Some(PlanarGroupRow::static_kv(*rlabel, right, DotSemantic::Normal))
            })
            .collect();
        if !role_rows.is_empty() {
            out.push_str(&render_planar_group_box(&role_rows));
        }
    }

    let default_prov_prefill = if !store.default_provider_id.is_empty() {
        store.default_provider_id.as_str()
    } else {
        store.provider_pool.first().map(|p| p.id.as_str()).unwrap_or("")
    };
    const ROLE_OPTS: &[(&str, &str)] = &[("worker", "Worker 执行"), ("reviewer", "Reviewer 门禁"), ("auditor", "Auditor 审计"), ("explicit", "Explicit 主控"), ("implicit", "Implicit 编排"), ("ceo", "CEO 总控")];
    const FAILOVER_OPTS: &[(&str, &str)] = &[("on_failure", "故障回退 (on_failure)"), ("disabled", "禁止回退 (disabled)")];
    let r1 = [FormControlSpec::select("input-role-slot", ROLE_OPTS, "worker", 136), FormControlSpec::text("input-role-prov", default_prov_prefill, "Provider ID (如 codex-main)")];
    let r2 = [FormControlSpec::text("input-role-model", &store.default_model_id, "指定模型 ID（留空用该 Provider 默认模型）"), FormControlSpec::select("input-role-failover", FAILOVER_OPTS, "on_failure", 146), FormControlSpec::bop_submit("保存路由", "provider-role-route")];
    out.push_str(&render_form_field_card(&[FormFieldRowSpec::multi(&r1, &[&r2])]));

    out.push_str(&render_sec_label("新增 / 更新 Provider（支持 32k maxTokens）", "Upsert"));
    const PROV_KINDS: &[(&str, &str)] = &[("http", "HTTP / OpenAI 兼容"), ("codex-oauth", "Codex OAuth"), ("agy", "AGY Antigravity"), ("pi", "Pi Local")];
    const PROV_PROTOS: &[(&str, &str)] = &[("responses", "responses 协议"), ("chat-completions", "chat-completions"), ("anthropic-messages", "anthropic-messages")];
    let p1 = [FormControlSpec::text("input-prov-id", "", "Provider ID (如 omlx-local)"), FormControlSpec::text("input-prov-label", "", "显示名称 (如 Local oMLX)")];
    let p2 = [FormControlSpec::select("input-prov-kind", PROV_KINDS, "http", 0), FormControlSpec::select("input-prov-proto", PROV_PROTOS, "responses", 0)];
    let p3 = [FormControlSpec::text("input-prov-base", "", "API Base (如 127.0.0.1:8000/v1)"), FormControlSpec::password("input-prov-key", "API Key（本机或 OAuth 可留空）")];
    let p4 = [
        FormControlSpec::text("input-prov-model", "", "默认模型 ID (如 qwen3-coder-next)"),
        FormControlSpec::TextInput { id: "input-prov-maxtok", input_type: "number", value: "32768", placeholder: "", width_px: 108, extra_attrs: r#" min="1024" max="262144" title="单次输出 maxTokens 上限（默认 32768）""# },
        FormControlSpec::bop_submit("+ 保存 Provider", "provider-upsert"),
    ];
    out.push_str(&render_form_field_card(&[FormFieldRowSpec::multi(&p1, &[&p2, &p3, &p4])]));
}

fn emit_settings_html(vm: SettingsViewModel<'_>) -> Result<String, String> {
    let store = vm.store;
    let active_tier_key = match vm.layer {
        SettingsLayer::ClientConnectionAndAccount => "client",
        SettingsLayer::RemoteServerAndProviders => "server",
    };

    let mut out = String::with_capacity(7600);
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
            out.push_str(&render_sec_label(&format!("当前所连远端服务器：{host_name}"), &store.remote_flags.active_daemon_version));

            match sub {
                "providers" => {
                    render_providers_sub_tab(store, &mut out);
                }
                "mcp" => {
                    out.push_str(&render_mcp_picker_chip(
                        &store.mcp_servers,
                        &store.mcp_candidates,
                        &store.selected_mcp_servers,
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
                            let granted =
                                perm.status == "granted" || perm.status == "not_applicable";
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

                    out.push_str(&render_sec_label(&format!("本地机器密码保险箱（0600 隔离 · 已存 {} 台）", store.vault_entries.len()), "Vault"));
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
                    let v1 = [FormControlSpec::text("input-vault-dev", "", "机器标识 (如 hk-vps)"), FormControlSpec::text("input-vault-user", "", "账号 (如 root)")];
                    let v2 = [FormControlSpec::password("input-vault-pw", "sudo / SSH 密码（绝不回传明文）"), FormControlSpec::bop_submit("保存保险箱", "vault-save")];
                    out.push_str(&render_form_field_card(&[FormFieldRowSpec::captioned("新增/更新机器 sudo & SSH 凭证（仅存本机 ~/.humanagent/security/machine-vault.json）", &v1, &[&v2])]));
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
    fn renders_both_client_connection_layer_and_remote_server_provider_mcp_ota_layer() {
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
        assert!(srv_providers.contains("data-bop-form=\"provider-upsert\""));
        assert!(srv_providers.contains("data-bop-form=\"provider-role-route\""));

        for sub in ["mcp", "channels", "safety", "ota"] {
            store
                .apply_action(UiV2Action::SetServerSettingsTab { tab: sub.into() })
                .unwrap();
            let sub_html = render_dual_layer_settings_chip(&store).unwrap();
            if sub == "mcp" {
                assert!(sub_html.contains("data-bop-form=\"mcp-upsert\""));
            }
            if sub == "safety" {
                assert!(sub_html.contains("本地机器密码保险箱"));
            }
            assert!(!sub_html.contains("3b82f6"));
        }
    }
}
