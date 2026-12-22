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
    render_chip_btn, render_endpoint_account_chip, render_mcp_picker_chip, render_pill_tab_strip,
    render_planar_group_box, render_sec_label, render_two_tier_switcher, ChipBtn, PlanarGroupRow,
    TabOption,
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

#[derive(Debug, Clone, Copy)]
pub struct V2ProviderRoleRule {
    pub key: &'static str,
    pub label: &'static str,
    pub is_primary: bool,
    pub default_effort: &'static str,
}

// @table:decisions object=UiV2ProviderSubTab kind=provider_sub_tab module=dual_layer_settings_chip
pub const V2_PROVIDER_SUB_TAB_TABLE: &[TabOption<'static>] = &[
    TabOption {
        key: "routing",
        label: "路由表",
    },
    TabOption {
        key: "pool",
        label: "连接池",
    },
];

// @table:decisions object=UiV2ProviderRole kind=provider_role_slot module=dual_layer_settings_chip
pub const V2_PROVIDER_ROLE_TABLE: &[V2ProviderRoleRule] = &[
    V2ProviderRoleRule { key: "explicit", label: "交互 Agent", is_primary: true, default_effort: "默认" },
    V2ProviderRoleRule { key: "implicit", label: "隐式编排", is_primary: true, default_effort: "默认" },
    V2ProviderRoleRule { key: "worker", label: "Worker", is_primary: true, default_effort: "high" },
    V2ProviderRoleRule { key: "task_review", label: "任务审查", is_primary: true, default_effort: "medium" },
    V2ProviderRoleRule { key: "auditor", label: "深度审计", is_primary: true, default_effort: "medium" },
    V2ProviderRoleRule { key: "tech_master", label: "技术大师", is_primary: true, default_effort: "high" },
    V2ProviderRoleRule { key: "memory_review", label: "记忆审查", is_primary: false, default_effort: "medium" },
    V2ProviderRoleRule { key: "patrol", label: "巡检", is_primary: false, default_effort: "默认" },
    V2ProviderRoleRule { key: "image_gen", label: "生图", is_primary: false, default_effort: "默认" },
];

#[derive(Debug, Clone, Copy)]
pub struct V2ProviderEffortRule {
    pub value: &'static str,
    pub label: &'static str,
}

// @table:decisions object=UiV2ProviderEffort kind=provider_effort_option module=dual_layer_settings_chip
pub const V2_PROVIDER_EFFORT_TABLE: &[V2ProviderEffortRule] = &[
    V2ProviderEffortRule { value: "", label: "默认" },
    V2ProviderEffortRule { value: "low", label: "low" },
    V2ProviderEffortRule { value: "medium", label: "medium" },
    V2ProviderEffortRule { value: "high", label: "high" },
    V2ProviderEffortRule { value: "xhigh", label: "xhigh" },
    V2ProviderEffortRule { value: "off", label: "off" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V2FallbackDisplayKind {
    Disabled,
    Configured,
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct V2ProviderFallbackDisplayRule {
    pub is_disabled: Option<bool>,
    pub has_fallback: Option<bool>,
    pub kind: V2FallbackDisplayKind,
    pub css_cls: &'static str,
}

// @table:decisions object=UiV2ProviderFallbackDisplay kind=provider_fallback_display module=dual_layer_settings_chip
pub const V2_PROVIDER_FALLBACK_DISPLAY_TABLE: &[V2ProviderFallbackDisplayRule] = &[
    V2ProviderFallbackDisplayRule {
        is_disabled: Some(true),
        has_fallback: None,
        kind: V2FallbackDisplayKind::Disabled,
        css_cls: "is-disabled",
    },
    V2ProviderFallbackDisplayRule {
        is_disabled: Some(false),
        has_fallback: Some(true),
        kind: V2FallbackDisplayKind::Configured,
        css_cls: "is-configured",
    },
    V2ProviderFallbackDisplayRule {
        is_disabled: Some(false),
        has_fallback: Some(false),
        kind: V2FallbackDisplayKind::None,
        css_cls: "is-muted",
    },
];

fn resolve_v2_fallback_display(
    failover_strategy: &str,
    fallback_provider: &str,
    fallback_model: &str,
) -> (String, &'static str) {
    let is_disabled = failover_strategy == "disabled" || failover_strategy == "none";
    let has_fallback = !fallback_provider.trim().is_empty();
    let rule = appsdk_table_engine::find_rule(V2_PROVIDER_FALLBACK_DISPLAY_TABLE, |r| {
        r.is_disabled.is_none_or(|v| v == is_disabled)
            && r.has_fallback.is_none_or(|v| v == has_fallback)
    })
    .ok()
    .flatten()
    .unwrap_or(&V2_PROVIDER_FALLBACK_DISPLAY_TABLE[2]);
    let text = match rule.kind {
        V2FallbackDisplayKind::Disabled => "禁用".to_string(),
        V2FallbackDisplayKind::Configured => {
            if fallback_model.trim().is_empty() {
                format!("→ {fallback_provider}")
            } else {
                format!("→ {fallback_provider} / {fallback_model}")
            }
        }
        V2FallbackDisplayKind::None => "—".to_string(),
    };
    (text, rule.css_cls)
}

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

fn render_inline_two_col_picker(
    store: &UiV2AppStore,
    scope: &str,
    role_key: &str,
    field_kind: &str,
    cur_provider: &str,
    cur_model: &str,
    allow_inherit: bool,
) -> String {
    let enabled: Vec<_> = store.provider_pool.iter().filter(|p| p.enabled).collect();
    let left_pid = if !store.provider_ui_picker_provider.is_empty()
        && enabled.iter().any(|p| p.id == store.provider_ui_picker_provider)
    {
        store.provider_ui_picker_provider.as_str()
    } else if !cur_provider.is_empty() && enabled.iter().any(|p| p.id == cur_provider) {
        cur_provider
    } else {
        enabled.first().map(|p| p.id.as_str()).unwrap_or("")
    };
    let scope_esc = escape_html(scope);
    let role_esc = escape_html(role_key);
    let field_esc = escape_html(field_kind);

    let mut left_html = String::new();
    if allow_inherit {
        let sel = if cur_provider.is_empty() && cur_model.is_empty() { " is-selected" } else { "" };
        left_html.push_str(&format!(
            r#"<button type="button" class="v2-pick-row{sel}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="{field_esc}" data-bop-arg3=""><span>继承默认</span></button>"#
        ));
    }
    for p in &enabled {
        let act = if p.id == left_pid { " is-active" } else { "" };
        let pid_esc = escape_html(&p.id);
        left_html.push_str(&format!(
            r#"<button type="button" class="v2-pick-row{act}" data-bop="provider_ui:{pid_esc}:select_picker_provider"><span>{pid_esc}</span><span class="v2-pick-meta">{}</span></button>"#,
            p.models.len()
        ));
    }

    let mut right_html = String::new();
    if let Some(p) = enabled.iter().find(|p| p.id == left_pid) {
        let pid_esc = escape_html(&p.id);
        for m in &p.models {
            let is_sel = cur_provider == p.id && cur_model == *m;
            let cls = if is_sel { "v2-pick-row is-selected" } else { "v2-pick-row" };
            let mark = if is_sel { "<span>✓</span>" } else { "" };
            let m_esc = escape_html(m);
            right_html.push_str(&format!(
                r#"<button type="button" class="{cls}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="{field_esc}" data-bop-arg3="{pid_esc}|{m_esc}"><span>{m_esc}</span>{mark}</button>"#
            ));
        }
        if p.models.is_empty() {
            right_html.push_str(&format!(
                r#"<button type="button" class="v2-pick-row" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="{field_esc}" data-bop-arg3="{pid_esc}|"><span>使用默认模型</span></button>"#
            ));
        }
    } else {
        right_html.push_str(r#"<div class="v2-pick-empty">暂无启用 Provider</div>"#);
    }

    format!(
        r#"<div class="v2-prov-picker-grid"><div class="v2-prov-picker-col" role="listbox">{left_html}</div><div class="v2-prov-picker-col" role="listbox">{right_html}</div></div><div class="v2-prov-picker-foot"><button type="button" class="text-link-mini" data-bop="provider_ui::close_cell">收起</button></div>"#
    )
}

fn render_routing_row_html(
    store: &UiV2AppStore,
    scope: &str,
    role_key: &str,
    label: &str,
    is_default_row: bool,
    cur_prov: &str,
    cur_model: &str,
    cur_effort: &str,
    cur_fb_strategy: &str,
    cur_fb_prov: &str,
    cur_fb_model: &str,
) -> String {
    let model_text = if cur_prov.is_empty() {
        if scope != "global" && scope != "ceo" {
            "继承全局".to_string()
        } else if is_default_row {
            "未选择".to_string()
        } else {
            "继承默认".to_string()
        }
    } else if cur_model.is_empty() {
        cur_prov.to_string()
    } else {
        format!("{cur_prov} / {cur_model}")
    };
    let model_muted = if cur_prov.is_empty() { " is-muted" } else { "" };
    let effort_text = if is_default_row {
        "—"
    } else if cur_effort.is_empty() {
        "默认"
    } else {
        cur_effort
    };
    let effort_muted = if cur_effort.is_empty() || is_default_row {
        " is-muted"
    } else {
        ""
    };
    let (fb_text, fb_cls) = if is_default_row {
        ("—".to_string(), "is-muted")
    } else {
        resolve_v2_fallback_display(cur_fb_strategy, cur_fb_prov, cur_fb_model)
    };
    let role_esc = escape_html(role_key);
    let prov_esc = escape_html(cur_prov);
    let fb_prov_esc = escape_html(cur_fb_prov);
    let effort_cell = if is_default_row {
        r#"<span class="v2-prov-cell-static is-muted">—</span>"#.to_string()
    } else {
        format!(
            r#"<button type="button" class="v2-prov-cell-btn{effort_muted}" data-bop="provider_ui:effort:open_cell" data-bop-arg1="{role_esc}">{}</button>"#,
            escape_html(effort_text)
        )
    };
    let fb_cell = if is_default_row {
        r#"<span class="v2-prov-cell-static is-muted">—</span>"#.to_string()
    } else {
        format!(
            r#"<button type="button" class="v2-prov-cell-btn {fb_cls}" data-bop="provider_ui:fallback:open_cell" data-bop-arg1="{role_esc}" data-bop-arg2="{fb_prov_esc}">{}</button>"#,
            escape_html(&fb_text)
        )
    };
    let mut html = format!(
        r#"<tr><td class="v2-prov-col-role">{}</td><td><button type="button" class="v2-prov-cell-btn{model_muted}" data-bop="provider_ui:model:open_cell" data-bop-arg1="{role_esc}" data-bop-arg2="{prov_esc}">{}</button></td><td>{effort_cell}</td><td>{fb_cell}</td></tr>"#,
        escape_html(label),
        escape_html(&model_text),
    );

    if let Some((open_kind, open_key)) = &store.provider_ui_open_cell {
        if open_key == role_key {
            let scope_esc = escape_html(scope);
            let inner = match open_kind.as_str() {
                "model" => render_inline_two_col_picker(
                    store,
                    scope,
                    role_key,
                    "model",
                    cur_prov,
                    cur_model,
                    !is_default_row || (scope != "global" && scope != "ceo"),
                ),
                "effort" => {
                    let mut pills = String::new();
                    for er in V2_PROVIDER_EFFORT_TABLE {
                        let act = if cur_effort == er.value { " is-active" } else { "" };
                        pills.push_str(&format!(
                            r#"<button type="button" class="v2-scope-pill{act}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="effort" data-bop-arg3="{}">{}</button>"#,
                            escape_html(er.value),
                            escape_html(er.label),
                        ));
                    }
                    format!(
                        r#"<div class="v2-prov-effort-row">{pills}<button type="button" class="text-link-mini" data-bop="provider_ui::close_cell">收起</button></div>"#
                    )
                }
                "fallback" => {
                    let none_act = if cur_fb_strategy != "disabled" && cur_fb_prov.is_empty() {
                        " is-active"
                    } else {
                        ""
                    };
                    let dis_act = if cur_fb_strategy == "disabled" {
                        " is-active"
                    } else {
                        ""
                    };
                    let head = format!(
                        r#"<div class="v2-prov-effort-row"><button type="button" class="v2-scope-pill{none_act}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="fallback" data-bop-arg3="none">无备用</button><button type="button" class="v2-scope-pill{dis_act}" data-bop="provider:{scope_esc}:set_scoped_route" data-bop-arg1="{role_esc}" data-bop-arg2="fallback" data-bop-arg3="disabled">禁用回退</button></div>"#
                    );
                    format!(
                        "{head}{}",
                        render_inline_two_col_picker(
                            store,
                            scope,
                            role_key,
                            "fallback",
                            cur_fb_prov,
                            cur_fb_model,
                            false,
                        )
                    )
                }
                _ => String::new(),
            };
            if !inner.is_empty() {
                html.push_str(&format!(
                    r#"<tr class="v2-prov-popover-row"><td colspan="4">{inner}</td></tr>"#
                ));
            }
        }
    }
    html
}

fn render_providers_sub_tab(store: &UiV2AppStore, out: &mut String) {
    let tab = if store.provider_ui_tab == "pool" {
        "pool"
    } else {
        "routing"
    };
    let mut tabs_html = String::from(r#"<div class="v2-prov-subtabs" role="tablist">"#);
    for t in V2_PROVIDER_SUB_TAB_TABLE {
        let act = if t.key == tab { " is-active" } else { "" };
        tabs_html.push_str(&format!(
            r#"<button type="button" role="tab" class="v2-scope-pill{act}" data-bop="provider_ui:{}:set_tab">{}</button>"#,
            t.key, t.label
        ));
    }
    tabs_html.push_str("</div>");
    out.push_str(&tabs_html);

    if tab == "routing" {
        let scope = if store.provider_ui_scope.is_empty() {
            "global"
        } else {
            store.provider_ui_scope.as_str()
        };
        let is_ceo = scope == "ceo";
        let is_proj = scope != "global" && !is_ceo;

        let mut scope_ids: Vec<(&str, String, bool)> = vec![
            ("global", "全局".to_string(), false),
            (
                "ceo",
                "CEO 独立路由".to_string(),
                store
                    .role_routing
                    .get("ceo")
                    .is_some_and(|s| !s.provider.is_empty() || !s.model.is_empty()),
            ),
        ];
        for p in &store.projects {
            let has_ov = store.project_provider_overrides.contains_key(&p.id);
            scope_ids.push((p.id.as_str(), p.name.clone(), has_ov));
        }
        for pid in store.project_provider_overrides.keys() {
            if !scope_ids.iter().any(|(id, _, _)| *id == pid.as_str()) {
                scope_ids.push((pid.as_str(), format!("项目 {pid}"), true));
            }
        }

        let mut scope_html = String::from(r#"<div class="v2-prov-scope-bar"><div class="v2-prov-scope-pills">"#);
        for (sid, slabel, has_ov) in &scope_ids {
            let act = if *sid == scope { " is-active" } else { "" };
            let dot = if *has_ov {
                r#"<span class="v2-scope-dot"></span>"#
            } else {
                ""
            };
            scope_html.push_str(&format!(
                r#"<button type="button" class="v2-scope-pill{act}" data-bop="provider_ui:{}:set_scope">{}{dot}</button>"#,
                escape_html(sid),
                escape_html(slabel),
            ));
        }
        scope_html.push_str("</div>");
        if is_proj && store.project_provider_overrides.contains_key(scope) {
            scope_html.push_str(&format!(
                r#"<button type="button" class="text-link-mini" data-bop="provider:{}:clear_project_override">恢复继承</button>"#,
                escape_html(scope)
            ));
        }
        scope_html.push_str("</div>");
        out.push_str(&scope_html);

        let mut rows_html = String::new();
        if is_ceo {
            let slot = store.role_routing.get("ceo");
            rows_html.push_str(&render_routing_row_html(
                store,
                "ceo",
                "ceo",
                "CEO 交互总控",
                false,
                slot.map(|s| s.provider.as_str()).unwrap_or(""),
                slot.map(|s| s.model.as_str()).unwrap_or(""),
                slot.map(|s| s.effort.as_str()).unwrap_or(""),
                slot.map(|s| s.failover_strategy.as_str()).unwrap_or(""),
                slot.map(|s| s.fallback_provider.as_str()).unwrap_or(""),
                slot.map(|s| s.fallback_model.as_str()).unwrap_or(""),
            ));
        } else {
            let (def_p, def_m, role_map) = if is_proj {
                if let Some(ov) = store.project_provider_overrides.get(scope) {
                    (
                        ov.default_provider.as_str(),
                        ov.default_model.as_str(),
                        Some(&ov.subagent_defaults),
                    )
                } else {
                    ("", "", None)
                }
            } else {
                (
                    store.default_provider_id.as_str(),
                    store.default_model_id.as_str(),
                    Some(&store.role_routing),
                )
            };
            rows_html.push_str(&render_routing_row_html(
                store,
                scope,
                "default",
                if is_proj { "项目默认" } else { "默认" },
                true,
                def_p,
                def_m,
                "",
                "",
                "",
                "",
            ));
            for role in V2_PROVIDER_ROLE_TABLE.iter().filter(|r| r.is_primary) {
                let slot = role_map.and_then(|m| m.get(role.key));
                rows_html.push_str(&render_routing_row_html(
                    store,
                    scope,
                    role.key,
                    role.label,
                    false,
                    slot.map(|s| s.provider.as_str()).unwrap_or(""),
                    slot.map(|s| s.model.as_str()).unwrap_or(""),
                    slot.map(|s| s.effort.as_str()).unwrap_or(""),
                    slot.map(|s| s.failover_strategy.as_str()).unwrap_or(""),
                    slot.map(|s| s.fallback_provider.as_str()).unwrap_or(""),
                    slot.map(|s| s.fallback_model.as_str()).unwrap_or(""),
                ));
            }
            let more_lbl = if store.provider_ui_show_more_roles {
                "▾ 收起更多角色"
            } else {
                "▸ 更多角色（记忆审查 · 巡检 · 生图）"
            };
            rows_html.push_str(&format!(
                r#"<tr class="v2-prov-more-row"><td colspan="4"><button type="button" class="text-link-mini" data-bop="provider_ui::toggle_more_roles">{more_lbl}</button></td></tr>"#
            ));
            for role in V2_PROVIDER_ROLE_TABLE.iter().filter(|r| !r.is_primary) {
                let slot = role_map.and_then(|m| m.get(role.key));
                let customized = slot.is_some_and(|s| {
                    !s.provider.is_empty()
                        || !s.model.is_empty()
                        || !s.effort.is_empty()
                        || s.failover_strategy == "disabled"
                });
                let opened = store
                    .provider_ui_open_cell
                    .as_ref()
                    .is_some_and(|(_, k)| k == role.key);
                if store.provider_ui_show_more_roles || customized || opened {
                    rows_html.push_str(&render_routing_row_html(
                        store,
                        scope,
                        role.key,
                        role.label,
                        false,
                        slot.map(|s| s.provider.as_str()).unwrap_or(""),
                        slot.map(|s| s.model.as_str()).unwrap_or(""),
                        slot.map(|s| s.effort.as_str()).unwrap_or(""),
                        slot.map(|s| s.failover_strategy.as_str()).unwrap_or(""),
                        slot.map(|s| s.fallback_provider.as_str()).unwrap_or(""),
                        slot.map(|s| s.fallback_model.as_str()).unwrap_or(""),
                    ));
                }
            }
        }
        out.push_str(&format!(
            r#"<div class="v2-prov-table-wrap"><table class="v2-prov-table"><thead><tr><th scope="col">角色</th><th scope="col">模型 (Provider / Model)</th><th scope="col">思考档位</th><th scope="col">回退</th></tr></thead><tbody>{rows_html}</tbody></table></div>"#
        ));
        return;
    }

    // Pool tab: compact 5-column table + inline ··· menu + single-page Add/Edit form.
    out.push_str(
        r#"<div class="v2-prov-pool-head"><span class="v2-prov-pool-title">连接池</span><div style="display:inline-flex;gap:6px;"><button type="button" class="chip-btn" data-bop="provider:all:health_probe">全部探活</button><button type="button" class="chip-btn is-active" data-bop="provider_ui:pool_add:open_cell">+ 添加</button></div></div>"#,
    );

    let mut pool_rows = String::new();
    for p in &store.provider_pool {
        let is_cur = p.id == store.default_provider_id;
        let dot_cls = if !p.enabled {
            "off"
        } else if p.healthy {
            "ok"
        } else {
            "prob"
        };
        let pid_esc = escape_html(&p.id);
        let def_tag = if is_cur {
            r#"<span class="v2-prov-def-tag">默认</span>"#
        } else {
            ""
        };
        let type_lbl = if p.kind == "http" && !p.protocol.is_empty() {
            format!("HTTP · {}", p.protocol)
        } else {
            p.kind.clone()
        };
        let status_txt = if !p.quota_note.is_empty() {
            p.quota_note.clone()
        } else if p.enabled {
            "可用".to_string()
        } else {
            "已停用".to_string()
        };
        pool_rows.push_str(&format!(
            r#"<tr><td><span class="dot {dot_cls}"></span></td><td><strong>{}</strong>{def_tag}<span class="v2-pick-meta"> {pid_esc}</span></td><td class="v2-pick-meta">{}</td><td class="is-num">{}</td><td class="v2-pick-meta">{}</td><td class="is-ops"><button type="button" class="chip-btn" data-bop="provider_ui:pool_edit:open_cell" data-bop-arg1="{pid_esc}">编辑</button><button type="button" class="chip-btn" data-bop="provider_ui:pool_menu:open_cell" data-bop-arg1="{pid_esc}">···</button></td></tr>"#,
            escape_html(&p.label),
            escape_html(&type_lbl),
            p.models.len(),
            escape_html(&status_txt),
        ));
        if store
            .provider_ui_open_cell
            .as_ref()
            .is_some_and(|(k, id)| k == "pool_menu" && id == &p.id)
        {
            let mut btns = Vec::new();
            if !is_cur && p.enabled {
                btns.push(render_chip_btn(&ChipBtn::bop("设为默认", &format!("provider:{pid_esc}:set_defaults"), None, false)));
            }
            btns.push(render_chip_btn(&ChipBtn::bop("探针验证", &format!("provider:{pid_esc}:probe"), Some(&p.kind), false)));
            btns.push(render_chip_btn(&ChipBtn::bop("拉取模型", &format!("provider:{pid_esc}:discover_models"), Some(&p.kind), false)));
            if p.kind.contains("oauth") {
                btns.push(render_chip_btn(&ChipBtn::bop("导入本机凭证", &format!("provider:{pid_esc}:oauth_import_local"), None, false)));
                btns.push(render_chip_btn(&ChipBtn::bop("浏览器 OAuth", &format!("provider:{pid_esc}:oauth_start"), None, false)));
            }
            btns.push(render_chip_btn(&ChipBtn::bop("移除", &format!("provider:{pid_esc}:delete"), None, false)));
            pool_rows.push_str(&format!(
                r#"<tr class="v2-prov-popover-row"><td colspan="6"><div class="v2-prov-menu-strip">{}</div></td></tr>"#,
                btns.join("")
            ));
        }
    }
    if store.provider_pool.is_empty() {
        pool_rows.push_str(r#"<tr><td colspan="6" class="v2-pick-empty">连接池为空</td></tr>"#);
    }
    out.push_str(&format!(
        r#"<div class="v2-prov-table-wrap"><table class="v2-prov-pool-table"><thead><tr><th scope="col">状态</th><th scope="col">名称</th><th scope="col">类型</th><th scope="col" class="is-num">模型</th><th scope="col">额度 / 状态</th><th scope="col" class="is-ops">操作</th></tr></thead><tbody>{pool_rows}</tbody></table></div>"#
    ));

    let editor_open = store
        .provider_ui_open_cell
        .as_ref()
        .filter(|(k, _)| k == "pool_add" || k == "pool_edit");
    if let Some((kind_key, edit_id)) = editor_open {
        let existing = if kind_key == "pool_edit" {
            store.provider_pool.iter().find(|p| p.id == *edit_id)
        } else {
            None
        };
        let (id_val, lbl_val, base_val, model_val, maxtok_val) = match existing {
            Some(p) => (
                escape_html(&p.id),
                escape_html(&p.label),
                escape_html(&p.base_url),
                escape_html(p.models.first().map(String::as_str).unwrap_or("")),
                p.max_tokens.max(1024),
            ),
            None => (String::new(), String::new(), String::new(), String::new(), 32768),
        };
        let adv_lbl = if store.provider_ui_show_advanced {
            "▾ 收起高级选项"
        } else {
            "▸ 高级选项"
        };
        let adv_html = if store.provider_ui_show_advanced {
            format!(
                r#"<div style="display:flex;gap:6px;margin-top:6px;"><input type="text" id="input-prov-model" class="mono-input" style="margin-top:0;flex:1;" value="{model_val}" placeholder="默认模型 ID" autocomplete="off" /><input type="number" id="input-prov-maxtok" class="mono-input" style="margin-top:0;width:108px;" value="{maxtok_val}" min="1024" max="262144" title="maxTokens" /></div>"#
            )
        } else {
            format!(
                r#"<input type="hidden" id="input-prov-model" value="{model_val}" /><input type="hidden" id="input-prov-maxtok" value="{maxtok_val}" />"#
            )
        };
        out.push_str(&format!(
            r#"<div class="group-box" style="margin-top:10px;"><div class="mono-field-row"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px;"><strong style="font-size:12px;">{}</strong><button type="button" class="text-link-mini" data-bop="provider_ui::close_cell">取消</button></div><div style="display:flex;gap:6px;"><input type="text" id="input-prov-id" class="mono-input" style="margin-top:0;flex:1;" value="{id_val}" placeholder="Provider ID" autocomplete="off" /><input type="text" id="input-prov-label" class="mono-input" style="margin-top:0;flex:1;" value="{lbl_val}" placeholder="显示名称" autocomplete="off" /></div><div style="display:flex;gap:6px;margin-top:6px;"><select id="input-prov-kind" class="mono-input" style="margin-top:0;flex:1;"><option value="http" selected>HTTP</option><option value="codex-oauth">Codex OAuth</option><option value="agy">AGY</option><option value="pi">Pi</option></select><select id="input-prov-proto" class="mono-input" style="margin-top:0;flex:1;"><option value="responses" selected>responses</option><option value="chat-completions">chat-completions</option><option value="anthropic-messages">anthropic-messages</option></select></div><div style="display:flex;gap:6px;margin-top:6px;"><input type="text" id="input-prov-base" class="mono-input" style="margin-top:0;flex:1;" value="{base_val}" placeholder="Base URL" autocomplete="off" /><input type="password" id="input-prov-key" class="mono-input" style="margin-top:0;flex:1;" placeholder="API Key（可选）" autocomplete="new-password" /></div><div style="margin-top:6px;"><button type="button" class="text-link-mini" data-bop="provider_ui::toggle_advanced">{adv_lbl}</button></div>{adv_html}<div style="display:flex;justify-content:flex-end;margin-top:8px;"><button type="button" class="mini-pill-action" data-bop-form="provider-upsert" style="background:#ffffff;color:#000000;font-weight:650;">保存</button></div></div></div>"#,
            if existing.is_some() { format!("编辑 {id_val}") } else { "添加 Provider".to_string() }
        ));
    }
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
        assert!(srv_providers.contains("v2-prov-table"));
        assert!(!srv_providers.contains("input-role-prov"));

        crate::live_sync::on_generic_backend_op(&mut store, "provider_ui", "pool", "set_tab", "", "", "");
        crate::live_sync::on_generic_backend_op(&mut store, "provider_ui", "pool_add", "open_cell", "", "", "");
        let srv_pool_add = render_dual_layer_settings_chip(&store).unwrap();
        assert!(srv_pool_add.contains("v2-prov-pool-table"));
        assert!(srv_pool_add.contains("data-bop-form=\"provider-upsert\""));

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
