//! Batch 1 dead-code and duplicate-helper removal audit.
//!
//! These assertions lock the physical removal of zero-reference symbols and
//! duplicate helpers without changing public runtime behavior.

const S5_ONTOLOGY: &str = include_str!("../src/ontology/s5_turn_verification.rs");
const S6_ONTOLOGY: &str = include_str!("../src/ontology/s6_escalation_intake.rs");
const SSE_DECODE: &str = include_str!("../../ha-operators/src/wasm_chips/sse_decode.rs");
const STALL_DETECT: &str =
    include_str!("../../ha-runtime/src/patrol_timer_runtime/watchdog/stall_detect.rs");
const OTA_UPGRADE: &str = include_str!("../../ha-server/src/daemon/ota_upgrade.rs");
const HOT_OVERRIDE: &str = include_str!("../../ha-runtime/src/hot_override.rs");
const STORAGE: &str = include_str!("../../ha-runtime/src/storage.rs");
const TECH_MASTER_EVOLUTION: &str = include_str!("../../ha-runtime/src/tech_master_evolution.rs");
const AGENT_IDENTITY_JS: &str = include_str!("../../../docs/ui/operators/agent-identity.js");
const OP_TABLE_JS: &str = include_str!("../../../docs/ui/operators/op-table.js");
const PANEL_LIFECYCLE_JS: &str = include_str!("../../../docs/ui/operators/panel-lifecycle.js");
const INSPECTOR_PANELS_JS: &str = include_str!("../../../docs/ui/views/inspector-panels.js");
const STATS_VIEW_JS: &str = include_str!("../../../docs/ui/views/stats-view.js");
const SESSION_STREAM_CHIPS_JS: &str =
    include_str!("../../../docs/ui/operators/session-stream-chips.js");
const BRIDGE_JS: &str = include_str!("../../../docs/ui/api/bridge.js");
const REMOTE_AUTH_GUARD_JS: &str = include_str!("../../../docs/ui/operators/remote-auth-guard.js");

#[test]
fn batch1_dead_code_and_duplicate_helpers_are_removed() {
    assert!(!SSE_DECODE.contains("pub fn incomplete("));
    assert!(!STALL_DETECT.contains("pub fn detect_zombie_lifecycle_tasks("));

    assert!(!S5_ONTOLOGY.contains("fn non_empty("));
    assert!(S5_ONTOLOGY.contains("use super::non_empty;"));
    assert!(!S6_ONTOLOGY.contains("fn non_empty("));
    assert!(S6_ONTOLOGY.contains("non_empty"));

    assert!(!OTA_UPGRADE.contains("fn copy_dir_recursive("));
    assert!(OTA_UPGRADE.contains("ha_types::atomic_fs::copy_dir_recursive("));
    assert!(!HOT_OVERRIDE.contains("fn copy_dir_files("));
    assert!(HOT_OVERRIDE.contains("ha_types::atomic_fs::copy_dir_recursive("));
    assert!(!STORAGE.contains("fn is_valid_date_slug("));
    assert!(!TECH_MASTER_EVOLUTION.contains("fn is_valid_date_slug("));
    assert!(!TECH_MASTER_EVOLUTION.contains("fn truncate_tail("));
    assert!(!TECH_MASTER_EVOLUTION.contains("fn format_version_id("));

    for dead_export in [
        "isAgentIdentityHydrated",
        "getAgentRoleIdentityMap",
        "isControlPlaneRole",
        "isGlobalBgSingletonRole",
        "isReviewerRole",
    ] {
        assert!(!AGENT_IDENTITY_JS.contains(dead_export));
    }
    assert!(!OP_TABLE_JS.contains("formatLocaleDateTime"));
    assert!(!PANEL_LIFECYCLE_JS.contains("createPanelCurrentGuard"));
    assert!(!INSPECTOR_PANELS_JS.contains("onOpenProject:"));
    assert!(!INSPECTOR_PANELS_JS.contains("onOpenView:"));

    assert!(!STATS_VIEW_JS.contains("function fmtPct("));
    assert!(!SESSION_STREAM_CHIPS_JS.contains("function formatCompactTokenCount("));
    assert!(SESSION_STREAM_CHIPS_JS.contains("formatCompactTokenCount"));
    assert!(BRIDGE_JS.contains("export function isLoopbackHost("));
    assert!(!REMOTE_AUTH_GUARD_JS.contains("function isLoopbackHost("));
    assert!(REMOTE_AUTH_GUARD_JS.contains("import { isLoopbackHost }"));
}
