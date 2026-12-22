//! Whitebox behavioral regression tests for Z3H zero-branch surface chips.

use super::*;
use crate::ops::{DrawerKind, PrimaryScene, SettingsLayer};
use crate::store::{UiV2Action, UiV2AppStore};

const Z3H_TARGETS: &[&str] = &[
    "app_shell_chip.rs",
    "borderless_stream_chip.rs",
    "ceo_pulse_ckpt_chip.rs",
    "composer_inject_chip.rs",
    "dual_layer_settings_chip.rs",
    "project_global_panels_chip.rs",
    "space_index_chip.rs",
];

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");

fn production_prefix(src: &str) -> &str {
    src.split("#[cfg(test)]")
        .next()
        .unwrap_or(src)
}

fn count_if_match_tokens(src: &str) -> usize {
    src.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| *tok == "if" || *tok == "match")
        .count()
}

#[test]
fn z3h_target_files_declare_circuit_pure_and_zero_branch() {
    for name in Z3H_TARGETS {
        let rel = format!("src/chips/{name}");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(&rel);
        let src = std::fs::read_to_string(&path).map_err(|e| format!("read {rel}: {e}")).unwrap();
        assert!(
            src.lines().take(24).any(|line| line.trim() == PURE_HEADER),
            "{rel} must declare the circuit-pure header"
        );
        let prod = production_prefix(&src);
        assert_eq!(
            count_if_match_tokens(prod),
            0,
            "{rel} production section must have zero handwritten if/match tokens"
        );
    }
}

#[test]
fn z3h_app_shell_preserves_mobile_and_desktop_composition() {
    let mut store = UiV2AppStore::new(392);
    let mobile = render_app_shell_chip(&store).unwrap();
    assert!(mobile.contains("is-mobile-four-corner"));
    assert!(!mobile.contains("3b82f6"));

    store.apply_action(UiV2Action::Resize { viewport_width_px: 1280 }).unwrap();
    let desktop = render_app_shell_chip(&store).unwrap();
    assert!(desktop.contains("ha-adaptive-drawer"));
    assert!(desktop.contains("is-"));

    store.apply_action(UiV2Action::SetSettingsLayer { layer: SettingsLayer::RemoteServerAndProviders }).unwrap();
    let opened = render_app_shell_chip(&store).unwrap();
    assert!(opened.contains("2. 远端 · 服务器与 Provider"));
    assert!(!opened.to_ascii_lowercase().contains("3b82f6"));
}

#[test]
fn z3h_ceo_pulse_and_borderless_stream_preserve_scene_rendering() {
    let mut store = UiV2AppStore::new(392);
    let ceo_pulse = render_ceo_pulse_ckpt_chip(&store).unwrap();
    assert!(ceo_pulse.contains("各项目待审批汇总投影"));
    assert!(ceo_pulse.contains("HumanAgent"));
    let stream = render_borderless_stream_chip(&store).unwrap();
    assert!(stream.contains("CEO 全局总控"));
    assert!(stream.contains("跨机项目实时脉冲"));
    assert!(!stream.contains("3b82f6"));

    store.apply_action(UiV2Action::SelectProject { project_id: "humanagent".into() }).unwrap();
    let project_stream = render_borderless_stream_chip(&store).unwrap();
    assert!(project_stream.contains("v2-task-mini-grid") || project_stream.contains("看板"));

    store.apply_action(UiV2Action::DrillTask { task_id: "task-reviewer-gate".into() }).unwrap();
    let drill = render_borderless_stream_chip(&store).unwrap();
    assert!(drill.contains("返回上一会话"));
    assert!(drill.contains("ReviewReceipt"));
}

#[test]
fn z3h_composer_and_space_index_preserve_interactive_surfaces() {
    let store = UiV2AppStore::new(392);
    let dock = render_composer_dock_chip(&store).unwrap();
    assert!(dock.contains("composer") || dock.contains("input"));
    let drawer = render_composer_inject_drawer_chip(&store);
    assert!(!drawer.contains("3b82f6"));

    let index = render_space_index_chip(&store).unwrap();
    assert!(index.contains("项目") || index.contains("CEO"));
    let ceo_index = render_space_index_chip(&UiV2AppStore::new(392)).unwrap();
    assert!(ceo_index.contains("CEO 全局总控"));
}

#[test]
fn z3h_dual_layer_settings_preserves_all_layers_and_server_tabs() {
    let mut store = UiV2AppStore::new(392);
    let client = render_dual_layer_settings_chip(&store).unwrap();
    assert!(client.contains("App 端"));
    assert!(client.contains("远端"));

    store.apply_action(UiV2Action::SetSettingsLayer { layer: SettingsLayer::RemoteServerAndProviders }).unwrap();
    for tab in ["providers", "mcp", "channels", "safety", "ota"] {
        store.apply_action(UiV2Action::SetServerSettingsTab { tab: tab.into() }).unwrap();
        let html = render_dual_layer_settings_chip(&store).unwrap();
        assert!(!html.is_empty(), "server tab {tab} must render");
        assert!(!html.contains("3b82f6"));
    }
    store.apply_action(UiV2Action::SetServerSettingsTab { tab: "providers".into() }).unwrap();
    let providers = render_dual_layer_settings_chip(&store).unwrap();
    assert!(providers.contains("Provider"));
    assert!(providers.contains("路由表"));
}

#[test]
fn z3h_project_global_panels_preserve_bento_and_all_panels() {
    let mut store = UiV2AppStore::new(392);
    store.scene = PrimaryScene::CeoOriginHome;
    store.drawer.drawer_kind = DrawerKind::BentoHub;
    let bento = render_project_global_panels_chip(&store).unwrap();
    assert!(bento.contains("CEO 全局统筹百宝箱"));
    assert!(bento.contains("Board 五泳道看板"));
    assert!(bento.contains("Graph 拓扑调用链"));

    store.drawer.drawer_kind = DrawerKind::ProjectOrGlobalPanel;
    for tab in [
        "board", "history", "graph", "design", "overview", "bugs", "tickets", "members",
        "patrol", "browser", "inbox", "memory", "stats",
    ] {
        store.apply_action(UiV2Action::OpenPanel { panel_tab: tab.into() }).unwrap();
        let html = render_project_global_panels_chip(&store).unwrap();
        assert!(!html.is_empty(), "panel {tab} must render");
        assert!(!html.contains("3b82f6"), "panel {tab} must stay monochrome");
    }
}
