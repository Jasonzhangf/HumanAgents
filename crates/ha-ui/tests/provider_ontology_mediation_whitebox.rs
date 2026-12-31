//! Whitebox ontology complete mediation & declarative conformance tests for Provider Workbench
//! (BUG-proj-787818a8-0250):
//! 1. Legacy bypass paths (`fn render_pool_tab`, `fn render_providers_sub_tab`,
//!    `fn render_server_sub_tab`, and JS `f === 'provider-upsert'`) must be ablated.
//! 2. `crates/ha-ui/build.rs` must enforce compile-time fitness function `[G4]` sealing
//!    Provider Workbench state and forbidding handwritten protocol branches in the UI chip.
//! 3. `provider_editor` must export authoritative declarative tables
//!    (`PROVIDER_EDITOR_KIND_TABLE`, `PROVIDER_EDITOR_PROTOCOL_TABLE`,
//!    `PROVIDER_PROBE_VISUAL_TABLE`, `PROVIDER_UI_OP_TABLE`, `SETTINGS_TAB_SURFACE_TABLE`)
//!    and sealed `ProviderWorkbenchState`.

use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn legacy_provider_bypass_paths_are_ablated() {
    let root = repo_root();
    let chip_src = fs::read_to_string(root.join("crates/ha-ui/src/chips/dual_layer_settings_chip.rs"))
        .expect("read dual_layer_settings_chip.rs");
    for forbidden in [
        "fn render_pool_tab(",
        "fn render_providers_sub_tab(",
        "fn render_server_sub_tab(",
        "data-bop-form=\"provider-upsert\"",
    ] {
        assert!(
            !chip_src.contains(forbidden),
            "legacy bypass `{forbidden}` must be ablated from dual_layer_settings_chip.rs"
        );
    }

    let html = fs::read_to_string(root.join("docs/ui/v2/index.html")).expect("read index.html");
    assert!(
        !html.contains("f === 'provider-upsert'"),
        "legacy JS bypass `provider-upsert` must be ablated from docs/ui/v2/index.html"
    );
}

#[test]
fn build_rs_enforces_g4_provider_workbench_complete_mediation() {
    let build_rs = fs::read_to_string(repo_root().join("crates/ha-ui/build.rs"))
        .expect("read crates/ha-ui/build.rs");
    assert!(
        build_rs.contains("COMPILE_GATE_VIOLATION [G4]"),
        "crates/ha-ui/build.rs must enforce [G4] Provider Workbench complete mediation gate"
    );
    for forbidden in [
        ".provider_editor.",
        ".provider_model_probes",
        ".provider_probe_inflight_tags",
        ".provider_probe_seq",
        "fn render_pool_tab",
        "data-bop-form=\\\"provider-upsert\\\"",
        "== \\\"codex-responses\\\"",
        "== \\\"chat-completions\\\"",
        "== \\\"anthropic-messages\\\"",
        "== \\\"openai-chat\\\"",
    ] {
        assert!(
            build_rs.contains(forbidden),
            "crates/ha-ui/build.rs [G4] must check forbidden pattern `{forbidden}`"
        );
    }
}

#[test]
fn provider_editor_exports_declarative_tables_and_sealed_state() {
    let pe_src = fs::read_to_string(repo_root().join("crates/ha-ui/src/provider_editor.rs"))
        .expect("read provider_editor.rs");
    for required in [
        "pub struct ProviderId(",
        "pub enum ProviderEditorTarget",
        "pub struct ProviderWorkbenchState",
        "pub struct SealedProviderHttpOp",
        "pub const PROVIDER_EDITOR_KIND_TABLE",
        "pub const PROVIDER_EDITOR_PROTOCOL_TABLE",
        "pub const PROVIDER_CACHE_KEY_MODE_TABLE",
        "pub const PROVIDER_EDITOR_FIELD_TABLE",
        "pub const PROVIDER_UI_OP_TABLE",
        "pub const PROVIDER_PROBE_VISUAL_TABLE",
        "pub const SETTINGS_TAB_SURFACE_TABLE",
        "appsdk_table_engine::find_rule",
    ] {
        assert!(
            pe_src.contains(required),
            "provider_editor.rs must declare `{required}`"
        );
    }

    let store_src = fs::read_to_string(repo_root().join("crates/ha-ui/src/store.rs"))
        .expect("read store.rs");
    assert!(
        store_src.contains("pub(crate) provider_workbench: crate::provider_editor::ProviderWorkbenchState"),
        "UiV2AppStore must hold sealed `pub(crate) provider_workbench: ProviderWorkbenchState`"
    );
    for naked in [
        "pub provider_editor:",
        "pub provider_model_probes:",
        "pub provider_probe_seq:",
        "pub provider_probe_inflight_tags:",
    ] {
        assert!(
            !store_src.contains(naked),
            "naked pub field `{naked}` must be removed from UiV2AppStore"
        );
    }
}
