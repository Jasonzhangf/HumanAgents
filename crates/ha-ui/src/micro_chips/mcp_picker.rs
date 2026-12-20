//! Tier-1 Shared Micro-Chip `MC11 UiV2McpPickerChip` (`O01 + O02 + MC01 + MC02`).
//!
//! Renders the strict opt-in MCP server selector, external candidate 1-click importer, and
//! `/api/mcp/*` server pool CRUD / live probe controls.
//! Reused across (`fan-in = 2`):
//! 1. `C4 ComposerInjectCircuit`: Per-turn opt-in MCP toggle + external candidate quick import,
//! 2. `C7 DualLayerSettingsCircuit` (`mcp` sub-tab): Full MCP server pool management (stdio / Streamable HTTP add, enable/disable, probe, delete).

use crate::icons::{DotSemantic, IconId};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerRow {
    pub name: String,
    pub enabled: bool,
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub description: String,
    pub connected: bool,
    pub cached_tool_count: u32,
    pub last_error: Option<String>,
}

impl McpServerRow {
    pub fn target_summary(&self) -> String {
        if self.transport == "streamable_http" && !self.url.is_empty() {
            format!("HTTP · {}", self.url)
        } else if !self.command.is_empty() {
            if self.args.is_empty() {
                format!("stdio · {}", self.command)
            } else {
                format!("stdio · {} {}", self.command, self.args.join(" "))
            }
        } else {
            self.transport.clone()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCandidateRow {
    pub name: String,
    pub source_kind: String,
    pub transport: String,
    pub target_summary: String,
    pub already_configured: bool,
}

#[derive(Clone, Copy)]
pub struct McpPickerReq<'a> {
    pub servers: &'a [McpServerRow],
    pub candidates: &'a [McpCandidateRow],
    pub selected_names: &'a [String],
    pub show_crud_controls: bool,
}

#[derive(Clone, Copy)]
pub struct ValidatedMcpPickerReq<'a> {
    servers: &'a [McpServerRow],
    candidates: &'a [McpCandidateRow],
    selected_names: &'a [String],
    show_crud_controls: bool,
}

const _: () = assert!(std::mem::size_of::<McpPickerReq<'static>>() <= 64);
const _: () = assert!(std::mem::size_of::<ValidatedMcpPickerReq<'static>>() <= 64);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for McpPickerReq<'a> {
    type Output = ValidatedMcpPickerReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedMcpPickerReq {
            servers: req.servers,
            candidates: req.candidates,
            selected_names: req.selected_names,
            show_crud_controls: req.show_crud_controls,
        })
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedMcpPickerReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_mcp_picker_html(req))
    }
}

#[compile_chips(typed)]
pub fn ui_v2_mcp_picker_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, McpPickerReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2McpPickerChip",
        "mcp_picker_req",
        "mcp_picker_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "mcp_picker_req",
                "validated_mcp_picker",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_mcp_picker",
                "mcp_picker_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

pub fn render_mcp_picker_chip(
    servers: &[McpServerRow],
    candidates: &[McpCandidateRow],
    selected_names: &[String],
    show_crud_controls: bool,
) -> String {
    ui_v2_mcp_picker_chip()
        .run(
            &UI_V2_CHIP_POLICY_TABLE,
            McpPickerReq {
                servers,
                candidates,
                selected_names,
                show_crud_controls,
            },
        )
        .unwrap_or_default()
}

/// Renders the compact opt-in MCP chips bar above the composer input when `>= 1` server is selected.
pub fn render_selected_mcp_pills_bar(selected_names: &[String]) -> String {
    if selected_names.is_empty() {
        return String::new();
    }
    let mut pills = String::new();
    for name in selected_names {
        let esc = escape_html(name);
        pills.push_str(&format!(
            r#"<button type="button" class="chip-btn" data-bop="mcp:{esc}:toggle_select" title="点击取消本轮挂载 {esc}" style="background:#222222;color:#ffffff;font-size:11.5px;padding:3px 9px;">{esc} ×</button>"#
        ));
    }
    format!(
        r#"<div class="target-ref-pill" style="display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:6px;padding:6px 11px;margin-bottom:7px;border-radius:10px;background:#161616;border:1px solid rgba(255,255,255,0.09);font-size:12px;"><span>{}</span><div style="display:flex;flex-wrap:wrap;gap:6px;">{pills}</div></div>"#,
        render_dot_label(
            DotSemantic::Normal,
            &format!("MCP · {} 项按需启用", selected_names.len()),
            true
        )
    )
}

fn emit_mcp_picker_html(req: ValidatedMcpPickerReq<'_>) -> String {
    let mut out = String::with_capacity(2800);
    out.push_str(&format!(
        r#"<div class="settings-sec-label"><span>按需 MCP 插件选择（默认零加载 · 已选 {} 项）</span><span>MCP</span></div>"#,
        req.selected_names.len()
    ));

    if req.servers.is_empty() {
        out.push_str(
            r#"<div class="group-box" style="padding:12px 14px;font-size:12px;color:var(--text-2);">当前尚未配置 MCP 服务 · 可从下方本地扫描候选一键导入，或手动新增 stdio / HTTP MCP 服务</div>"#,
        );
    } else if !req.show_crud_controls {
        let rows: Vec<PlanarGroupRow> = req
            .servers
            .iter()
            .map(|srv| {
                let is_sel = req.selected_names.iter().any(|s| s == &srv.name);
                let dot = if srv.last_error.is_some() || !srv.enabled {
                    DotSemantic::Abnormal
                } else if is_sel || srv.connected {
                    DotSemantic::Normal
                } else {
                    DotSemantic::None
                };
                let status_note = if let Some(ref err) = srv.last_error {
                    format!("异常: {err}")
                } else if srv.cached_tool_count > 0 {
                    format!("{} 个工具 · {}", srv.cached_tool_count, srv.target_summary())
                } else {
                    srv.target_summary()
                };
                PlanarGroupRow {
                    leading_icon: Some((IconId::ToolSearch, dot)),
                    title: srv.name.clone(),
                    subtitle: Some(status_note),
                    trailing_text: Some(
                        if is_sel {
                            "本轮已勾选 ✓"
                        } else {
                            "勾选启用 ›"
                        }
                        .into(),
                    ),
                    trailing_dot: if is_sel {
                        DotSemantic::Normal
                    } else {
                        DotSemantic::None
                    },
                    action_attr: Some((
                        "data-bop".into(),
                        format!("mcp:{}:toggle_select", srv.name),
                    )),
                    highlighted: is_sel,
                }
            })
            .collect();
        out.push_str(&render_planar_group_box(&rows));
    } else {
        for srv in req.servers {
            let esc_name = escape_html(&srv.name);
            let is_sel = req.selected_names.iter().any(|s| s == &srv.name);
            let dot = if srv.last_error.is_some() || !srv.enabled {
                DotSemantic::Abnormal
            } else if srv.connected || srv.cached_tool_count > 0 {
                DotSemantic::Normal
            } else {
                DotSemantic::None
            };
            let state_badge = if !srv.enabled {
                "已停用".to_string()
            } else if srv.connected {
                format!("已连接 · {} 工具", srv.cached_tool_count)
            } else if srv.cached_tool_count > 0 {
                format!("按需就绪 · {} 工具", srv.cached_tool_count)
            } else {
                "待探活".to_string()
            };
            let next_en = if srv.enabled { "false" } else { "true" };
            let en_lbl = if srv.enabled { "停用" } else { "启用" };
            let sel_lbl = if is_sel { "移出本轮 ✓" } else { "加入本轮" };
            let sel_style = if is_sel {
                "background:#ffffff;color:#000000;font-weight:650;"
            } else {
                ""
            };
            let err_html = match &srv.last_error {
                Some(err) if !err.is_empty() => format!(
                    r#"<div style="font-size:11.5px;color:#ef4444;margin-top:4px;">{}</div>"#,
                    escape_html(err)
                ),
                _ => String::new(),
            };
            out.push_str(&format!(
                r#"<div class="group-box" style="padding:11px 14px;"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;"><strong style="color:#ffffff;font-size:13px;">{esc_name}</strong>{}</div><div style="font-size:11.5px;color:var(--text-2);font-family:var(--font-mono);margin-top:3px;">{}</div>{err_html}<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="chip-btn" data-bop="mcp:{esc_name}:toggle_select" style="{sel_style}">{sel_lbl}</button><button type="button" class="chip-btn" data-bop="mcp:{esc_name}:probe">探活工具</button><button type="button" class="chip-btn" data-bop="mcp:{esc_name}:set_enabled" data-bop-arg1="{next_en}">{en_lbl}</button><button type="button" class="chip-btn" data-bop="mcp:{esc_name}:delete">删除 ×</button></div></div>"#,
                render_dot_label(dot, &state_badge, false),
                escape_html(&srv.target_summary()),
            ));
        }
    }

    let unconfigured: Vec<&McpCandidateRow> = req
        .candidates
        .iter()
        .filter(|c| !c.already_configured)
        .take(12)
        .collect();
    if !unconfigured.is_empty() {
        out.push_str(&format!(
            r#"<div class="settings-sec-label"><span>扫描发现外部 MCP 配置（点击一键导入 · {} 项）</span><span>Import</span></div>"#,
            unconfigured.len()
        ));
        for c in unconfigured {
            let esc_n = escape_html(&c.name);
            let esc_src = escape_html(&c.source_kind);
            out.push_str(&format!(
                r#"<div class="group-box" style="padding:9px 13px;display:flex;align-items:center;justify-content:space-between;gap:8px;"><div style="min-width:0;"><div style="font-size:12.5px;font-weight:600;color:#ffffff;">{esc_n} <span style="font-size:11px;color:var(--text-2);">[{esc_src}]</span></div><div style="font-size:11px;color:var(--text-2);font-family:var(--font-mono);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">{}</div></div><button type="button" class="chip-btn" data-bop="mcp:{esc_n}:import" data-bop-arg1="{esc_src}" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">一键导入</button></div>"#,
                escape_html(&c.target_summary)
            ));
        }
    }

    if req.show_crud_controls {
        out.push_str(
            r#"<div class="settings-sec-label"><span>新增 / 更新 MCP 服务 (PUT /api/mcp/servers/{name})</span><span>Upsert</span></div><div class="group-box"><div class="mono-field-row"><div style="display:flex;gap:6px;"><input type="text" id="input-mcp-name" class="mono-input" style="margin-top:0;flex:1;" placeholder="服务名 (如 playwright)" autocomplete="off" /><select id="input-mcp-transport" class="mono-input" style="margin-top:0;width:138px;"><option value="stdio" selected>stdio 本地进程</option><option value="streamable_http">Streamable HTTP</option></select></div><div style="display:flex;gap:6px;margin-top:6px;"><input type="text" id="input-mcp-target" class="mono-input" style="margin-top:0;flex:1;" placeholder="命令 (如 npx) 或远端 MCP Endpoint" autocomplete="off" /><input type="text" id="input-mcp-args" class="mono-input" style="margin-top:0;flex:1;" placeholder="stdio 参数（空格分隔，HTTP 留空）" autocomplete="off" /><button type="button" class="mini-pill-action" data-bop-form="mcp-upsert" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">+ 保存 MCP</button></div></div></div>"#,
        );
    } else {
        let jump_rows = vec![PlanarGroupRow::interactive(
            Some((IconId::SysGear, DotSemantic::None)),
            "管理 MCP 服务器池（新增 / 探活 / 删除 / 扫描目录）",
            None,
            "打开设置 ›",
            "data-server-tab",
            "mcp",
        )];
        out.push_str(&render_planar_group_box(&jump_rows));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_opt_in_mcp_picker_import_candidates_and_crud_controls_without_blue() {
        let servers = vec![McpServerRow {
            name: "playwright".into(),
            enabled: true,
            transport: "stdio".into(),
            command: "npx".into(),
            args: vec!["@playwright/mcp".into()],
            url: String::new(),
            description: String::new(),
            connected: true,
            cached_tool_count: 14,
            last_error: None,
        }];
        let cands = vec![McpCandidateRow {
            name: "local-fs".into(),
            source_kind: "claude".into(),
            transport: "stdio".into(),
            target_summary: "stdio · mcp-fs".into(),
            already_configured: false,
        }];
        let selected = vec!["playwright".to_string()];
        let pills = render_selected_mcp_pills_bar(&selected);
        assert!(pills.contains("MCP · 1 项按需启用"));
        assert!(pills.contains("mcp:playwright:toggle_select"));

        let compact = render_mcp_picker_chip(&servers, &cands, &selected, false);
        assert!(compact.contains("本轮已勾选 ✓"));
        assert!(compact.contains("一键导入"));

        let full = render_mcp_picker_chip(&servers, &cands, &selected, true);
        assert!(full.contains("mcp:playwright:probe"));
        assert!(full.contains("mcp:playwright:delete"));
        assert!(full.contains("data-bop-form=\"mcp-upsert\""));
        assert!(!full.to_ascii_lowercase().contains("3b82f6"));
    }
}
