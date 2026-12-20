//! Tier-2 Composite Surface Chip `C4 ComposerInjectChip` (`O12 UiCircuit2 + MC01 + MC04 + MC09`).
//!
//! Replaces `composer-bar.js`, `composer-events.js`, `composer-submit-chips.js`, and
//! `composer-provider-picker.js` with two shared composable outputs:
//! 1. `render_composer_dock_chip`: Slash popup (`/compact` `/new` `/clear`), targeted task
//!    ask/instruct pill (`MC07` -> `C4`), FIFO queued prompts merge/Steer bar, bottom 4-corner
//!    input bar (`+` left inject, single input, voice/send), and bottom 3-icon origin dock
//!    (`CEO Home`, `Project/Scope Pill`, `4-Dot Bento Hub`);
//! 2. `render_composer_inject_drawer_chip`: Bottom-Left (`+`) Multimodal & `MC09` Provider->Model
//!    + `262K` layered context budget drawer.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_bento_grid, render_dot_label, render_provider_model_picker, BentoTileSpec,
};
use crate::ops::{escape_html, PrimaryScene};
use crate::store::{TargetTaskRef, UiV2AppStore};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

pub struct ComposerDockViewModel<'a> {
    pub scene: PrimaryScene,
    pub active_scope_label: String,
    pub draft: &'a str,
    pub slash_menu_open: bool,
    pub voice_listening: bool,
    pub queued_prompts: &'a [String],
    pub target_ref: Option<&'a TargetTaskRef>,
    pub context_pct: u64,
}

fn project_composer_vm(store: &UiV2AppStore) -> Result<ComposerDockViewModel<'_>, String> {
    let active_scope_label = match store.scene {
        PrimaryScene::CeoOriginHome => "主页 · CEO 全局".to_string(),
        PrimaryScene::ProjectExplicitSession => store
            .active_project()
            .map(|p| format!("项目 · {}", p.name))
            .unwrap_or_else(|| store.active_project_id.clone()),
        PrimaryScene::ImplicitReadonlyDrill => "只读审计观测".to_string(),
    };
    let limit = store.provider_model.context_limit_tokens;
    let context_pct = if limit == 0 {
        0
    } else {
        (u64::from(store.provider_model.context_used_tokens) * 100 / u64::from(limit)).min(100)
    };
    Ok(ComposerDockViewModel {
        scene: store.scene,
        active_scope_label,
        draft: &store.composer_draft,
        slash_menu_open: store.slash_menu_open,
        voice_listening: store.voice_listening,
        queued_prompts: &store.queued_prompts,
        target_ref: store.target_task_ref.as_ref(),
        context_pct,
    })
}

fn emit_composer_dock_html(vm: ComposerDockViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(2800);
    out.push_str(r#"<footer class="ha-composer-zone" aria-label="指令输入与四角底栏">"#);

    if vm.slash_menu_open {
        out.push_str(
            r#"<div class="slash-popup group-box" style="margin-bottom:8px;"><button type="button" class="group-item" data-slash-cmd="/compact"><strong>/compact</strong><span style="font-size:11.5px;color:#a0a0a0;">无损压缩历史轮次至 L3 Checkpoint</span></button><button type="button" class="group-item" data-slash-cmd="/new"><strong>/new</strong><span style="font-size:11.5px;color:#a0a0a0;">开启全新主会话轮次</span></button><button type="button" class="group-item" data-slash-cmd="/clear"><strong>/clear</strong><span style="font-size:11.5px;color:#a0a0a0;">清空排队队列与引用锚点</span></button></div>"#,
        );
    }

    if !vm.queued_prompts.is_empty() {
        out.push_str(&format!(
            r#"<div class="queued-steer-bar" style="display:flex;align-items:center;justify-content:space-between;gap:8px;padding:7px 12px;margin-bottom:8px;border-radius:12px;background:#161616;border:1px solid rgba(255,255,255,0.09);font-size:12px;"><span class="truncate">{} · 「{}」</span><button type="button" class="chip-btn" data-ui-act="merge-steer-queue" style="background:#ffffff;color:#000000;font-weight:650;flex-shrink:0;">合并 Steer ({})</button></div>"#,
            render_dot_label(DotSemantic::Normal, "排队待发", true),
            escape_html(&vm.queued_prompts[0]),
            vm.queued_prompts.len()
        ));
    }

    if let Some(tref) = vm.target_ref {
        let mode_lbl = if tref.mode == "ask" {
            "定向询问"
        } else {
            "定向指示"
        };
        out.push_str(&format!(
            r#"<div class="target-ref-pill" style="display:flex;align-items:center;justify-content:space-between;padding:6px 11px;margin-bottom:7px;border-radius:10px;background:#1c1c1c;font-size:12px;color:#ffffff;"><span><strong>[{mode_lbl}]</strong> {}</span><button type="button" class="text-link-mini" data-ui-act="clear-target-ref">取消 ×</button></div>"#,
            escape_html(&tref.title)
        ));
    }

    if vm.scene == PrimaryScene::ImplicitReadonlyDrill {
        out.push_str(
            r#"<div class="readonly-composer-lock" style="padding:10px 14px;border-radius:16px;background:#141414;color:#8e8e8e;font-size:12.5px;text-align:center;">隐式 / Auditor 只读审计视图禁止直接输入 · 请回主会话派发指令</div>"#,
        );
    } else {
        let placeholder = if vm.scene == PrimaryScene::CeoOriginHome {
            "向 CEO 下达跨项目指令，或输入 /compact..."
        } else {
            "向项目 Agent 发送需求、代码指令或 / 斜杠命令..."
        };
        let voice_dot = if vm.voice_listening {
            DotSemantic::Normal
        } else {
            DotSemantic::None
        };
        out.push_str(&format!(
            r#"<div class="composer-pill-bar" style="display:flex;align-items:center;gap:8px;padding:6px 8px;border-radius:24px;background:#161616;border:1px solid rgba(255,255,255,0.11);"><button type="button" class="corner-circle-btn" data-route="nav.composer_inject" title="多模态与模型上下文 ({}%)" aria-label="展开多模态与模型注入">＋</button><input type="text" id="ha-composer-input" class="composer-text-input" value="{}" placeholder="{placeholder}" autocomplete="off" style="flex:1;background:transparent;border:none;color:#ffffff;font-size:14px;outline:none;" /><button type="button" class="corner-circle-btn" data-ui-act="toggle-voice" aria-label="语音输入">{}</button><button type="button" class="corner-circle-btn" data-ui-act="submit-prompt" style="background:#ffffff;color:#000000;font-weight:700;" aria-label="发送">↑</button></div>"#,
            vm.context_pct,
            escape_html(vm.draft),
            render_icon_svg(IconId::VoiceWave, 16, voice_dot)
        ));
    }

    let home_active = if vm.scene == PrimaryScene::CeoOriginHome {
        " is-active"
    } else {
        ""
    };
    out.push_str(&format!(
        r#"<nav class="bottom-origin-dock" aria-label="底部三键空间导航" style="display:flex;align-items:center;justify-content:space-between;margin-top:8px;padding:2px 4px;"><button type="button" class="origin-dock-btn{home_active}" data-route="nav.home_ceo" title="回到默认主页 CEO">{}<span>CEO 主页</span></button><button type="button" class="scope-whisper-pill" data-route="nav.left_spaces"><span>{}</span></button><button type="button" class="origin-dock-btn" data-route="nav.bento_hub" title="打开工作台百宝箱">{}<span>面板</span></button></nav></footer>"#,
        render_icon_svg(
            IconId::CeoHome,
            16,
            if vm.scene == PrimaryScene::CeoOriginHome {
                DotSemantic::Normal
            } else {
                DotSemantic::None
            }
        ),
        escape_html(&vm.active_scope_label),
        render_icon_svg(IconId::BentoGrid, 16, DotSemantic::None)
    ));

    Ok(out)
}

fn step_composer_scene(store: &UiV2AppStore, _req: ()) -> Result<PrimaryScene, String> {
    Ok(store.scene)
}

fn step_composer_html(store: &UiV2AppStore, _scene: PrimaryScene) -> Result<String, String> {
    let vm = project_composer_vm(store)?;
    emit_composer_dock_html(vm)
}

/// Netlist-registered `UiV2ComposerDockCircuit` (`StaticChain::bind_chips`).
#[appsdk_chip_compiler::compile_chips(typed)]
pub fn ui_v2_composer_dock_circuit() -> impl CompositeChip<UiV2AppStore, (), String> {
    StaticChain::bind_chips(
        "UiV2ComposerDockCircuit",
        "composer_dock_req",
        "composer_dock_html",
        [
            Chip::new(
                "C4ResolveComposerScene",
                "composer_dock_req",
                "resolved_composer_scene",
                Effect::Pure,
                step_composer_scene,
            ),
            Chip::new(
                "C4EmitComposerHtml",
                "resolved_composer_scene",
                "composer_dock_html",
                Effect::Pure,
                step_composer_html,
            ),
        ],
    )
}

/// Renders the bottom composer bar, Slash menu, FIFO Steer bar, and 3-button origin dock.
pub fn render_composer_dock_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_composer_dock_circuit().run(store, ())
}

/// Renders the Bottom-Left (`+`) Multimodal Injection + `MC09 ProviderModelPickerChip` drawer body.
pub fn render_composer_inject_drawer_chip(store: &UiV2AppStore) -> String {
    let media_tiles = vec![
        BentoTileSpec {
            key: "pick_photo".into(),
            title: "相册与截图直传".into(),
            subtitle: "原生选择器 · 免填路径".into(),
            icon: IconId::ToolMedia,
            dot: DotSemantic::Normal,
            action_hint: Some("注入 ›".into()),
        },
        BentoTileSpec {
            key: "grant_folder".into(),
            title: "授权工作区目录".into(),
            subtitle: "加入免审批安全边界".into(),
            icon: IconId::ActFolder,
            dot: DotSemantic::None,
            action_hint: Some("选择 ›".into()),
        },
    ];
    let mut out = String::with_capacity(2400);
    out.push_str(r#"<div class="settings-sec-label"><span>多模态附件与目录授权</span><span>Native Bridge</span></div>"#);
    out.push_str(&render_bento_grid("data-bridge-pick", &media_tiles));
    out.push_str(r#"<div class="settings-sec-label" style="margin-top:12px;"><span>两步式 Provider → 模型与 262K 上下文预算</span><span>MC09</span></div>"#);
    out.push_str(&render_provider_model_picker(
        &store.provider_model,
        false,
        true,
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2Action;

    #[test]
    fn renders_slash_popup_queued_steer_bar_and_multimodal_mc09_drawer() {
        let mut store = UiV2AppStore::new(392);
        store
            .apply_action(UiV2Action::ComposerInput {
                text: "/co".into(),
            })
            .unwrap();
        let dock = render_composer_dock_chip(&store).unwrap();
        assert!(dock.contains("/compact"));
        assert!(dock.contains("合并 Steer (1)"));
        assert!(dock.contains("CEO 主页"));

        let drawer = render_composer_inject_drawer_chip(&store);
        assert!(drawer.contains("相册与截图直传"));
        assert!(drawer.contains("Codex OAuth ›"));
        assert!(drawer.contains("262K"));
        assert!(!drawer.contains("3b82f6"));
    }
}
