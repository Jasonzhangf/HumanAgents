//! Tier-2 Composite Surface Chip `C3 BorderlessStreamChip` (`O12 UiCircuit2 + MC01 + MC05 + MC06 + MC07 + O08 + O10`).
//!
//! Renders the pure `#000000` borderless center conversation canvas across all 3 `PrimaryScene`s:
//! 1. `CeoOriginHome` (`global:ceo` default Home with cross-project summary & quick scene pills);
//! 2. `ProjectExplicitSession` (`<project>:explicit` interactive session with `MC05` collapsible
//!    tool-call micro-icons, `MC06` 9-kind rich deliverables, inline `ask.user` decision cards,
//!    and `MC07` live delegated `Worker/Reviewer` strip);
//! 3. `ImplicitReadonlyDrill` (read-only SubWorker / Auditor journal observation with 1-tap return).

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_count_pill, render_dot_label, render_present_deck_html, render_task_action_card,
    render_tool_trace_fold,
};
use crate::ops::{escape_html, render_safe_markdown_html, FoldSet, PrimaryScene};
use crate::store::{AskUserCard, ConversationTurnEntry, UiV2AppStore};
use ha_types::TaskSnapshot;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

pub struct StreamCanvasViewModel<'a> {
    pub scene: PrimaryScene,
    pub daemon_base_url: &'a str,
    pub header_title: String,
    pub header_subtitle: String,
    pub status_notice: Option<&'a str>,
    pub turns: &'a [ConversationTurnEntry],
    pub folds: &'a FoldSet,
    pub live_tasks: Vec<&'a TaskSnapshot>,
    pub drill_task: Option<&'a TaskSnapshot>,
    pub show_scroll_jump_pill: bool,
    pub unread_below_count: u32,
}

fn project_stream_vm(store: &UiV2AppStore) -> Result<StreamCanvasViewModel<'_>, String> {
    let empty_slice: &[ConversationTurnEntry] = &[];
    let (header_title, header_subtitle, turns, drill_task) = match store.scene {
        PrimaryScene::CeoOriginHome => (
            "CEO 全局总控 (global:ceo)".to_string(),
            format!(
                "默认主页 · 在线主机 {} 台 · 待拍板 {} 项",
                store.hosts.iter().filter(|h| h.online).count(),
                store.pending_approval_count()
            ),
            store.ceo_turns.as_slice(),
            None,
        ),
        PrimaryScene::ProjectExplicitSession => {
            let proj_name = store
                .active_project()
                .map(|p| p.name.as_str())
                .unwrap_or(store.active_project_id.as_str());
            let list = store
                .project_turns
                .get(&store.active_project_id)
                .map(Vec::as_slice)
                .unwrap_or(empty_slice);
            (
                format!("{proj_name} · 交互主会话"),
                format!(
                    "{}:explicit · {} · {}",
                    store.active_project_id,
                    store.provider_model.active_provider,
                    store.provider_model.active_model
                ),
                list,
                None,
            )
        }
        PrimaryScene::ImplicitReadonlyDrill => {
            let tid = store.active_drill_task_id.as_deref().unwrap_or("subagent");
            let task = store.sse_store.get_task(tid);
            let title = task
                .map(|t| format!("只读会话下钻 · {}", t.title))
                .unwrap_or_else(|| format!("只读会话下钻 · {tid}"));
            (
                title,
                "隐式 / SubAgent 审计日志（禁止直接注入，保障职责隔离）".to_string(),
                empty_slice,
                task,
            )
        }
    };

    let live_tasks: Vec<&TaskSnapshot> = store
        .sse_store
        .tasks()
        .values()
        .filter(|t| {
            !t.archived
                && (store.scene == PrimaryScene::CeoOriginHome
                    || t.project_id.as_deref() == Some(store.active_project_id.as_str()))
        })
        .collect();

    Ok(StreamCanvasViewModel {
        scene: store.scene,
        daemon_base_url: &store.conn.active_url,
        header_title,
        header_subtitle,
        status_notice: store.remote_flags.status_notice.as_deref(),
        turns,
        folds: &store.folds,
        live_tasks,
        drill_task,
        show_scroll_jump_pill: store.scroll_anchor.reading_locked,
        unread_below_count: store.scroll_anchor.unread_below_count,
    })
}

fn render_ask_user_card(turn_id: &str, ask: &AskUserCard) -> String {
    let tid = escape_html(turn_id);
    if let Some(chosen) = &ask.resolved_choice {
        return format!(
            r#"<div class="ask-user-box" style="margin-top:10px;padding:11px 13px;border-radius:12px;background:#161616;border:1px solid rgba(255,255,255,0.10);">{}<div style="font-size:12.5px;color:#d6d6d6;margin-top:4px;">已确认选择：<strong>{}</strong></div></div>"#,
            render_dot_label(DotSemantic::Normal, "关键决策已拍板", true),
            escape_html(chosen)
        );
    }
    let mut opts = String::new();
    for opt in &ask.options {
        let clean = escape_html(opt);
        opts.push_str(&format!(
            r#"<button type="button" class="mini-pill-action" data-ask-turn="{tid}" data-ask-choice="{clean}" style="background:#222222;color:#ffffff;">{clean}</button>"#
        ));
    }
    format!(
        r#"<div class="ask-user-box" style="margin-top:10px;padding:12px 14px;border-radius:14px;background:#161616;border:1px solid rgba(255,255,255,0.16);"><div style="margin-bottom:6px;">{}</div><div style="font-size:13.5px;color:#ffffff;font-weight:600;margin-bottom:10px;">{}</div><div style="display:flex;flex-wrap:wrap;gap:8px;">{opts}</div></div>"#,
        render_dot_label(DotSemantic::Abnormal, "需要您拍板确认 (ask.user)", true),
        escape_html(&ask.question)
    )
}

fn emit_stream_html(vm: StreamCanvasViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(6400);
    out.push_str(r#"<main class="ha-stream-canvas" id="ha-stream-scroll">"#);

    // Whisper scene header + quick panel triggers (`Board / Graph / Design`) when inside a project
    let quick_project_pills = match vm.scene {
        PrimaryScene::ProjectExplicitSession => format!(
            r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="chip-btn" data-goto-panel="board">{}<span>Board 五泳道</span></button><button type="button" class="chip-btn" data-goto-panel="graph">{}<span>Graph 拓扑</span></button><button type="button" class="chip-btn" data-goto-panel="design">{}<span>Design 群聊</span></button><button type="button" class="chip-btn" data-goto-panel="bugs">{}<span>Bugs 账本</span></button></div>"#,
            render_icon_svg(IconId::PanelBoard, 13, DotSemantic::Normal),
            render_icon_svg(IconId::PanelGraph, 13, DotSemantic::None),
            render_icon_svg(IconId::PanelDesign, 13, DotSemantic::None),
            render_icon_svg(IconId::PanelBugs, 13, DotSemantic::Abnormal),
        ),
        PrimaryScene::ImplicitReadonlyDrill => String::from(
            r#"<div style="margin-top:8px;"><button type="button" class="chip-btn" data-route="nav.project_explicit" style="background:#ffffff;color:#000000;font-weight:650;">← 返回项目交互主会话</button></div>"#,
        ),
        PrimaryScene::CeoOriginHome => String::new(),
    };

    out.push_str(&format!(
        r#"<header class="stream-scene-whisper" style="padding:10px 0 14px;border-bottom:1px solid rgba(255,255,255,0.07);margin-bottom:14px;"><div style="display:flex;align-items:center;gap:8px;">{}<div><div style="font-size:15px;font-weight:650;color:#ffffff;">{}</div><div style="font-size:11.5px;color:var(--text-3);margin-top:2px;">{}</div></div></div>{quick_project_pills}</header>"#,
        render_icon_svg(
            if vm.scene == PrimaryScene::CeoOriginHome {
                IconId::AppMark
            } else if vm.scene == PrimaryScene::ImplicitReadonlyDrill {
                IconId::ToolAudit
            } else {
                IconId::ActFolder
            },
            22,
            DotSemantic::Normal
        ),
        escape_html(&vm.header_title),
        escape_html(&vm.header_subtitle),
    ));

    if let Some(notice) = vm.status_notice {
        out.push_str(&format!(
            r#"<div class="context-notice-pill" style="margin-bottom:12px;">{}</div>"#,
            render_dot_label(DotSemantic::Normal, notice, true)
        ));
    }

    if vm.scene == PrimaryScene::ImplicitReadonlyDrill {
        if let Some(task) = vm.drill_task {
            out.push_str(&render_task_action_card(task));
            if !task.review_receipts.is_empty() {
                for rcpt in &task.review_receipts {
                    out.push_str(&format!(
                        r#"<div class="group-box" style="margin-top:10px;padding:12px 14px;"><div style="font-size:12px;color:#a0a0a0;">ReviewReceipt · {}</div><div style="font-size:13.5px;color:#ffffff;margin-top:4px;">{}</div></div>"#,
                        escape_html(&rcpt.receipt_id),
                        escape_html(&rcpt.summary)
                    ));
                }
            }
        } else {
            out.push_str(
                r#"<div class="group-box" style="padding:14px;color:#a0a0a0;">未找到对应只读子任务快照</div>"#,
            );
        }
    } else {
        for turn in vm.turns {
            let tid = escape_html(&turn.turn_id);
            out.push_str(&format!(
                r#"<article class="stream-turn-block" data-turn-id="{tid}" style="margin-bottom:20px;"><div class="user-bubble-row" style="display:flex;justify-content:flex-end;margin-bottom:10px;"><div class="user-bubble" style="background:#1c1c1c;color:#ffffff;padding:10px 14px;border-radius:18px;max-width:86%;font-size:14px;line-height:1.5;">{}</div></div>"#,
                escape_html(&turn.user_prompt)
            ));

            let fold_key = format!("trace:{}", turn.turn_id);
            out.push_str(&render_tool_trace_fold(&fold_key, vm.folds, &turn.tool_traces));

            if !turn.assistant_markdown.trim().is_empty() {
                out.push_str(&format!(
                    r#"<div class="ai-borderless-prose" style="margin-top:10px;color:#eaeaea;font-size:14px;line-height:1.65;">{}</div>"#,
                    render_safe_markdown_html(&turn.assistant_markdown)
                ));
            }

            if !turn.deliverables.is_empty() {
                out.push_str(&format!(
                    r#"<div class="turn-deliverable-zone" style="margin-top:10px;">{}</div>"#,
                    render_present_deck_html(vm.daemon_base_url, &turn.deliverables)
                ));
            }

            if let Some(ask) = &turn.pending_ask {
                out.push_str(&render_ask_user_card(&turn.turn_id, ask));
            }

            out.push_str(&format!(
                r#"<div class="turn-micro-actions" style="display:flex;gap:10px;margin-top:8px;"><button type="button" class="text-link-mini" data-rerun-turn="{tid}">{}<span>从此轮重跑</span></button><button type="button" class="text-link-mini" data-copy-turn="{tid}">{}<span>复制结论</span></button></div></article>"#,
                render_icon_svg(IconId::ActRerun, 13, DotSemantic::None),
                render_icon_svg(IconId::ActCopy, 13, DotSemantic::None),
            ));
        }

        if !vm.live_tasks.is_empty() {
            out.push_str(&format!(
                r#"<section class="live-delegated-strip" aria-label="后台并行委派任务" style="margin-top:14px;padding-top:12px;border-top:1px solid rgba(255,255,255,0.08);"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;"><span style="font-size:12px;font-weight:600;color:#d6d6d6;">后台委派执行流 (SubWorkers / Reviewer)</span>{}</div>"#,
                render_count_pill(&format!("{} 活跃", vm.live_tasks.len()), DotSemantic::Normal)
            ));
            for snap in vm.live_tasks {
                out.push_str(&render_task_action_card(snap));
            }
            out.push_str("</section>");
        }
    }

    let jump_cls = if vm.show_scroll_jump_pill {
        "scroll-jump-pill is-visible"
    } else {
        "scroll-jump-pill"
    };
    let unread_suffix = if vm.unread_below_count > 0 {
        format!(" ({} 条新进展)", vm.unread_below_count)
    } else {
        String::new()
    };
    out.push_str(&format!(
        r#"<button type="button" id="ha-scroll-jump-pill" class="{jump_cls}" data-ui-act="jump-bottom">↓ 回到底部{}</button></main>"#,
        escape_html(&unread_suffix)
    ));
    Ok(out)
}

fn step_stream_scene(store: &UiV2AppStore, _req: ()) -> Result<PrimaryScene, String> {
    Ok(store.scene)
}

fn step_stream_html(store: &UiV2AppStore, _scene: PrimaryScene) -> Result<String, String> {
    let vm = project_stream_vm(store)?;
    emit_stream_html(vm)
}

/// Netlist-registered `UiV2BorderlessStreamCircuit` (`StaticChain::bind_chips`).
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn ui_v2_borderless_stream_circuit() -> impl CompositeChip<UiV2AppStore, (), String> {
    StaticChain::bind_chips(
        "UiV2BorderlessStreamCircuit",
        "stream_canvas_req",
        "stream_canvas_html",
        [
            Chip::new(
                "C3ResolveStreamScene",
                "stream_canvas_req",
                "resolved_stream_scene",
                Effect::Pure,
                step_stream_scene,
            ),
            Chip::new(
                "C3EmitStreamHtml",
                "resolved_stream_scene",
                "stream_canvas_html",
                Effect::Pure,
                step_stream_html,
            ),
        ],
    )
}

/// Renders `C3 BorderlessStreamChip` via `UiV2BorderlessStreamCircuit`.
pub fn render_borderless_stream_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_borderless_stream_circuit().run(store, ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2Action;

    #[test]
    fn renders_ceo_home_project_explicit_deliverables_and_readonly_drill() {
        let mut store = UiV2AppStore::new(392);
        let ceo_html = render_borderless_stream_chip(&store).unwrap();
        assert!(ceo_html.contains("CEO 全局总控 (global:ceo)"));
        assert!(ceo_html.contains("跨机项目实时脉冲"));

        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let proj_html = render_borderless_stream_chip(&store).unwrap();
        assert!(proj_html.contains("Board 五泳道"));
        assert!(proj_html.contains("Graph 拓扑"));
        assert!(proj_html.contains("Design 群聊"));
        assert!(proj_html.contains("ask.user"));
        assert!(proj_html.contains("[Worker]"));

        store
            .apply_action(UiV2Action::DrillTask {
                task_id: "task-reviewer-gate".into(),
            })
            .unwrap();
        let drill_html = render_borderless_stream_chip(&store).unwrap();
        assert!(drill_html.contains("只读会话下钻"));
        assert!(drill_html.contains("ReviewReceipt"));
        assert!(!drill_html.contains("3b82f6"));
    }
}
