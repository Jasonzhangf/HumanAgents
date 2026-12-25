//! Tier-1 Shared Micro-Chip `MC11 UiV2McpPickerChip` (`O01 + O02 + MC01 + MC02 + MC12 + MC13`).

// @chip:circuit-pure

use crate::icons::{DotSemantic, IconId};
use crate::micro_chips::action_bar_card::{
    render_chip_btn, render_entity_action_card, ChipBtn, EntityCardSpec,
};
use crate::micro_chips::planar_group_list::{render_planar_group_box, PlanarGroupRow};
use crate::micro_chips::section_fold::{render_empty_group_notice, render_sec_label};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    escape_html, ui_l0_dom_projection, ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard,
    UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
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
        let http = self.transport == "streamable_http" && !self.url.is_empty();
        let stdio = format!(
            "stdio · {}",
            mux::mux2_owned(
                self.args.is_empty(),
                self.command.clone(),
                format!("{} {}", self.command, self.args.join(" ")),
            )
        );
        mux::mux2_owned(
            http,
            format!("HTTP · {}", self.url),
            mux::mux2_owned(
                !self.command.is_empty(),
                stdio,
                self.transport.clone(),
            ),
        )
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
pub struct ValidatedMcpPickerReq<'a>(McpPickerReq<'a>);

const _: () = assert!(std::mem::size_of::<McpPickerReq<'static>>() <= 64);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for McpPickerReq<'a> {
    type Output = ValidatedMcpPickerReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedMcpPickerReq(req))
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedMcpPickerReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_mcp_picker_html(req.0))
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

pub fn render_selected_mcp_pills_bar(selected_names: &[String]) -> String {
    mux::mux2_lazy(
        selected_names.is_empty(),
        selected_names,
        |_| String::new(),
        |selected_names| {
            let mut pills = String::new();
            for name in selected_names {
                let label = format!("{name} ×");
                let op = format!("mcp:{name}:toggle_select");
                pills.push_str(&render_chip_btn(&ChipBtn::bop(&label, &op, None, false)));
            }
            format!(
                r#"<div class="target-ref-pill" style="display:flex;align-items:center;justify-content:space-between;flex-wrap:wrap;gap:6px;padding:6px 11px;margin-bottom:7px;border-radius:10px;background:var(--surface);border:1px solid color-mix(in srgb, var(--text) 9%, transparent);font-size:12px;"><span>{}</span><div style="display:flex;flex-wrap:wrap;gap:6px;">{pills}</div></div>"#,
                render_dot_label(
                    DotSemantic::Normal,
                    &format!("MCP · {} 项按需启用", selected_names.len()),
                    true
                )
            )
        },
    )
}

fn emit_mcp_picker_html(req: McpPickerReq<'_>) -> String {
    let mut out = String::with_capacity(2800);
    out.push_str(&render_sec_label(
        &format!(
            "按需 MCP 插件选择（默认零加载 · 已选 {} 项）",
            req.selected_names.len()
        ),
        "MCP",
    ));

    out.push_str(&mux::priority_mux_lazy(
        req,
        [
            (req.servers.is_empty(), emit_mcp_empty_servers),
            (!req.show_crud_controls, emit_mcp_compact_servers),
        ],
        emit_mcp_full_servers,
    ));

    out.push_str(&render_mcp_unconfigured_section(req));

    out.push_str(&mux::mux2_lazy(
        req.show_crud_controls,
        (),
        |_| render_mcp_crud_form(),
        |_| render_mcp_jump_rows(),
    ));

    out
}

fn emit_mcp_empty_servers(_req: McpPickerReq<'_>) -> String {
    render_empty_group_notice(
        "当前尚未配置 MCP 服务 · 可从下方本地扫描候选一键导入，或手动新增 stdio / HTTP MCP 服务",
    )
}

fn emit_mcp_compact_servers(req: McpPickerReq<'_>) -> String {
    let rows: Vec<PlanarGroupRow> = req
        .servers
        .iter()
        .map(|srv| {
            let is_sel = req.selected_names.iter().any(|s| s == &srv.name);
            let dot = mux::mux2(
                srv.last_error.is_some() || !srv.enabled,
                DotSemantic::Abnormal,
                mux::mux2(
                    is_sel || srv.connected,
                    DotSemantic::Normal,
                    DotSemantic::None,
                ),
            );
            let status_note = srv
                .last_error
                .as_deref()
                .map(|err| format!("异常: {err}"))
                .unwrap_or_else(|| {
                    mux::mux2_owned(
                        srv.cached_tool_count > 0,
                        format!("{} 个工具 · {}", srv.cached_tool_count, srv.target_summary()),
                        srv.target_summary(),
                    )
                });
            PlanarGroupRow {
                leading_icon: Some((IconId::ToolSearch, dot)),
                title: srv.name.clone(),
                subtitle: Some(status_note),
                trailing_text: Some(mux::mux2(is_sel, "本轮已勾选 ✓", "勾选启用 ›").into()),
                trailing_dot: mux::mux2(is_sel, DotSemantic::Normal, DotSemantic::None),
                action_attr: Some(("data-bop".into(), format!("mcp:{}:toggle_select", srv.name))),
                highlighted: is_sel,
            }
        })
        .collect();
    render_planar_group_box(&rows)
}

fn emit_mcp_full_servers(req: McpPickerReq<'_>) -> String {
    let mut out = String::new();
    for srv in req.servers {
        let is_sel = req.selected_names.iter().any(|s| s == &srv.name);
        let dot = mux::mux2(
            srv.last_error.is_some() || !srv.enabled,
            DotSemantic::Abnormal,
            mux::mux2(
                srv.connected || srv.cached_tool_count > 0,
                DotSemantic::Normal,
                DotSemantic::None,
            ),
        );
        let state_badge = mux::mux2_owned(
            !srv.enabled,
            "已停用".to_string(),
            mux::mux2_owned(
                srv.connected,
                format!("已连接 · {} 工具", srv.cached_tool_count),
                mux::mux2_owned(
                    srv.cached_tool_count > 0,
                    format!("按需就绪 · {} 工具", srv.cached_tool_count),
                    "待探活".to_string(),
                ),
            ),
        );
        let next_en = mux::mux2(srv.enabled, "false", "true");
        let en_lbl = mux::mux2(srv.enabled, "停用", "启用");
        let sel_lbl = mux::mux2(is_sel, "移出本轮 ✓", "加入本轮");
        let err_html = srv
            .last_error
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|err| {
                format!(
                    r#"<div style="font-size:11.5px;color:var(--status-danger);margin-top:4px;">{}</div>"#,
                    escape_html(err)
                )
            })
            .unwrap_or_default();
        let op_toggle = format!("mcp:{}:toggle_select", srv.name);
        let op_probe = format!("mcp:{}:probe", srv.name);
        let op_en = format!("mcp:{}:set_enabled", srv.name);
        let op_del = format!("mcp:{}:delete", srv.name);
        let btns = [
            ChipBtn::bop(sel_lbl, &op_toggle, None, is_sel),
            ChipBtn::bop("探活工具", &op_probe, None, false),
            ChipBtn::bop(en_lbl, &op_en, Some(next_en), false),
            ChipBtn::bop("删除 ×", &op_del, None, false),
        ];
        let right_html = render_dot_label(dot, &state_badge, false);
        let target = srv.target_summary();
        out.push_str(&render_entity_action_card(&EntityCardSpec {
            title: &srv.name,
            right_html: &right_html,
            subtitle: Some(&target),
            mono_subtitle: true,
            extra_html: &err_html,
            btns: &btns,
        }));
    }
    out
}

fn render_mcp_unconfigured_section(req: McpPickerReq<'_>) -> String {
    let unconfigured: Vec<&McpCandidateRow> = req
        .candidates
        .iter()
        .filter(|c| !c.already_configured)
        .take(12)
        .collect();
    mux::mux2_lazy(
        unconfigured.is_empty(),
        unconfigured,
        |_| String::new(),
        |unconfigured| {
            let mut out = String::new();
            out.push_str(&render_sec_label(
                &format!(
                    "扫描发现外部 MCP 配置（点击一键导入 · {} 项）",
                    unconfigured.len()
                ),
                "Import",
            ));
            for c in unconfigured {
                let import_op = format!("mcp:{}:import", c.name);
                let import_btn = render_chip_btn(&ChipBtn::bop(
                    "一键导入",
                    &import_op,
                    Some(&c.source_kind),
                    true,
                ));
                let title = format!("{} [{}]", c.name, c.source_kind);
                out.push_str(&render_entity_action_card(&EntityCardSpec {
                    title: &title,
                    right_html: &import_btn,
                    subtitle: Some(&c.target_summary),
                    mono_subtitle: true,
                    extra_html: "",
                    btns: &[],
                }));
            }
            out
        },
    )
}

fn render_mcp_crud_form() -> String {
    render_sec_label(
        "新增 / 更新 MCP 服务 (PUT /api/mcp/servers/{name})",
        "Upsert",
    ) + r#"<div class="group-box"><div class="mono-field-row"><div class="v2-form-stack"><div class="v2-form-grid-2"><div class="v2-form-field"><label class="v2-form-label" for="input-mcp-name">服务名</label><input type="text" id="input-mcp-name" class="mono-input" style="margin-top:0;" placeholder="例如 playwright" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-field"><label class="v2-form-label" for="input-mcp-transport">传输方式</label><select id="input-mcp-transport" class="mono-input" style="margin-top:0;"><option value="stdio" selected>stdio 本地进程</option><option value="streamable_http">Streamable HTTP</option></select></div></div><div class="v2-form-field"><label class="v2-form-label" for="input-mcp-target">命令或远端 MCP Endpoint</label><input type="text" id="input-mcp-target" class="mono-input" style="margin-top:0;" placeholder="例如 npx 或 https://example.com/mcp" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-field"><label class="v2-form-label" for="input-mcp-args">参数（可选，stdio 空格分隔）</label><input type="text" id="input-mcp-args" class="mono-input" style="margin-top:0;" placeholder="HTTP 模式留空" autocomplete="off" autocapitalize="off" autocorrect="off" spellcheck="false" /></div><div class="v2-form-actions"><button type="button" class="mini-pill-action" data-bop-form="mcp-upsert" style="background:var(--text);color:var(--bg);font-weight:650;">+ 保存 MCP</button></div></div></div></div>"#
}

fn render_mcp_jump_rows() -> String {
    let jump_rows = vec![PlanarGroupRow::interactive(
        Some((IconId::SysGear, DotSemantic::None)),
        "管理 MCP 服务器池（新增 / 探活 / 删除 / 扫描目录）",
        None,
        "打开设置 ›",
        "data-server-tab",
        "mcp",
    )];
    render_planar_group_box(&jump_rows)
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
