//! Table-mediated wire protocol codecs and discriminators for `ha-server`
//! CLI, daemon lifecycle, guardian supervisor, SSE node proxy, and HTTP routes.

use crate::guardian_op::GuardianFailureAction;

// @table:protocols id=ha_operators.cli_interactive_agent_role_wire object=CliInteractiveAgentRole module=server_wire_op direction=inbound protocol=cli-interactive-agent-role-wire
pub const CLI_INTERACTIVE_AGENT_ROLE_WIRE_TABLE: &[(&str, bool)] = &[
    ("explicit", true),
    ("ceo", true),
];

pub fn is_cli_interactive_agent_role(raw: &str) -> bool {
    appsdk_table_engine::find_rule(CLI_INTERACTIVE_AGENT_ROLE_WIRE_TABLE, |r| r.0 == raw)
        .expect("CLI_INTERACTIVE_AGENT_ROLE_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.cli_global_project_alias_wire object=CliGlobalProjectAlias module=server_wire_op direction=inbound protocol=cli-global-project-alias-wire
pub const CLI_GLOBAL_PROJECT_ALIAS_WIRE_TABLE: &[(&str, bool)] = &[
    ("ceo", true),
    ("global", true),
    ("全局", true),
];

pub fn is_cli_global_project_alias(lower: &str) -> bool {
    appsdk_table_engine::find_rule(CLI_GLOBAL_PROJECT_ALIAS_WIRE_TABLE, |r| r.0 == lower)
        .expect("CLI_GLOBAL_PROJECT_ALIAS_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.cli_bug_dispatch_value_flag object=CliBugDispatchValueFlag module=server_wire_op direction=inbound protocol=cli-bug-dispatch-value-flag
pub const CLI_BUG_DISPATCH_VALUE_FLAG_TABLE: &[(&str, bool)] = &[
    ("--url", true),
    ("--port", true),
    ("--project", true),
    ("-p", true),
    ("--actor", true),
    ("--timeout", true),
    ("--id", true),
];

pub fn is_cli_bug_dispatch_value_flag(arg: &str) -> bool {
    appsdk_table_engine::find_rule(CLI_BUG_DISPATCH_VALUE_FLAG_TABLE, |r| r.0 == arg)
        .expect("CLI_BUG_DISPATCH_VALUE_FLAG_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.cli_resolved_bug_status_wire object=CliResolvedBugStatus module=server_wire_op direction=inbound protocol=cli-resolved-bug-status-wire
pub const CLI_RESOLVED_BUG_STATUS_WIRE_TABLE: &[(&str, bool)] = &[
    ("resolved", true),
    ("closed", true),
];

pub fn is_cli_resolved_bug_status(status: &str) -> bool {
    appsdk_table_engine::find_rule(CLI_RESOLVED_BUG_STATUS_WIRE_TABLE, |r| r.0 == status)
        .expect("CLI_RESOLVED_BUG_STATUS_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonCliAction {
    Install,
    Restart,
    Uninstall,
    Releases,
    Rollback,
    Status,
}

// @table:protocols id=ha_operators.daemon_cli_action_wire object=DaemonCliAction module=server_wire_op direction=inbound protocol=daemon-cli-action-wire
pub const DAEMON_CLI_ACTION_WIRE_TABLE: &[(&str, DaemonCliAction)] = &[
    ("install", DaemonCliAction::Install),
    ("restart", DaemonCliAction::Restart),
    ("uninstall", DaemonCliAction::Uninstall),
    ("releases", DaemonCliAction::Releases),
    ("rollback", DaemonCliAction::Rollback),
    ("status", DaemonCliAction::Status),
];

pub fn parse_daemon_cli_action(sub: &str) -> Option<DaemonCliAction> {
    appsdk_table_engine::find_rule(DAEMON_CLI_ACTION_WIRE_TABLE, |r| r.0 == sub)
        .expect("DAEMON_CLI_ACTION_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopbackHttpHeaderKind {
    TransferEncoding,
    ContentLength,
}

// @table:protocols id=ha_operators.loopback_http_header_wire object=LoopbackHttpHeaderKind module=server_wire_op direction=inbound protocol=loopback-http-header-wire
pub const LOOPBACK_HTTP_HEADER_WIRE_TABLE: &[(&str, LoopbackHttpHeaderKind)] = &[
    ("transfer-encoding", LoopbackHttpHeaderKind::TransferEncoding),
    ("content-length", LoopbackHttpHeaderKind::ContentLength),
];

pub fn parse_loopback_http_header(key: &str) -> Option<LoopbackHttpHeaderKind> {
    let trimmed = key.trim();
    appsdk_table_engine::find_rule(LOOPBACK_HTTP_HEADER_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("LOOPBACK_HTTP_HEADER_WIRE_TABLE must have unique keys")
    .map(|r| r.1)
}

// @table:protocols id=ha_operators.node_role_override_wire object=NodeRoleOverride module=server_wire_op direction=inbound protocol=node-role-override-wire
pub const NODE_ROLE_OVERRIDE_WIRE_TABLE: &[(&str, &str)] = &[
    ("active_ceo", "active_ceo"),
    ("node_master", "node_master"),
    ("local_president", "node_master"),
];

pub fn normalize_node_role_override_wire(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(NODE_ROLE_OVERRIDE_WIRE_TABLE, |r| r.0 == trimmed)
        .expect("NODE_ROLE_OVERRIDE_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacosTccRequestKind {
    Accessibility,
    ScreenRecording,
    Automation,
}

// @table:protocols id=ha_operators.macos_tcc_request_wire object=MacosTccRequestKind module=server_wire_op direction=inbound protocol=macos-tcc-request-wire
pub const MACOS_TCC_REQUEST_WIRE_TABLE: &[(&str, MacosTccRequestKind)] = &[
    ("accessibility", MacosTccRequestKind::Accessibility),
    ("screen_recording", MacosTccRequestKind::ScreenRecording),
    ("automation", MacosTccRequestKind::Automation),
];

pub fn parse_macos_tcc_request_kind(raw: &str) -> Option<MacosTccRequestKind> {
    appsdk_table_engine::find_rule(MACOS_TCC_REQUEST_WIRE_TABLE, |r| r.0 == raw)
        .expect("MACOS_TCC_REQUEST_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.guardian_ceo_url_config_key object=GuardianCeoUrlConfigKey module=server_wire_op direction=inbound protocol=guardian-ceo-url-config-key
pub const GUARDIAN_CEO_URL_CONFIG_KEY_TABLE: &[(&str, bool)] = &[
    ("ceoUrl", true),
    ("ceo_url", true),
];

pub fn is_guardian_ceo_url_config_key(key: &str) -> bool {
    appsdk_table_engine::find_rule(GUARDIAN_CEO_URL_CONFIG_KEY_TABLE, |r| r.0 == key)
        .expect("GUARDIAN_CEO_URL_CONFIG_KEY_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.guardian_rollback_target_wire object=GuardianRollbackTarget module=server_wire_op direction=inbound protocol=guardian-rollback-target-wire
pub const GUARDIAN_ROLLBACK_TARGET_WIRE_TABLE: &[(&str, GuardianFailureAction)] = &[
    ("bedrock", GuardianFailureAction::FallbackToBedrock),
    ("lkg", GuardianFailureAction::RollbackToLkg),
    ("committed", GuardianFailureAction::RollbackToCommitted),
];

pub fn parse_guardian_rollback_target(raw: &str) -> Option<GuardianFailureAction> {
    let trimmed = raw.trim();
    appsdk_table_engine::find_rule(GUARDIAN_ROLLBACK_TARGET_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(trimmed)
    })
    .expect("GUARDIAN_ROLLBACK_TARGET_WIRE_TABLE must have unique keys")
    .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupPowerConfigKeyKind {
    UltraLowPowerFlag,
    TierValue,
    LowPowerFlag,
}

// @table:protocols id=ha_operators.startup_power_config_key object=StartupPowerConfigKeyKind module=server_wire_op direction=inbound protocol=startup-power-config-key
pub const STARTUP_POWER_CONFIG_KEY_TABLE: &[(&str, StartupPowerConfigKeyKind)] = &[
    ("ultra_low_power", StartupPowerConfigKeyKind::UltraLowPowerFlag),
    ("ultraLowPower", StartupPowerConfigKeyKind::UltraLowPowerFlag),
    ("tier", StartupPowerConfigKeyKind::TierValue),
    ("low_power", StartupPowerConfigKeyKind::LowPowerFlag),
    ("lowPower", StartupPowerConfigKeyKind::LowPowerFlag),
];

pub fn parse_startup_power_config_key(key: &str) -> Option<StartupPowerConfigKeyKind> {
    appsdk_table_engine::find_rule(STARTUP_POWER_CONFIG_KEY_TABLE, |r| r.0 == key)
        .expect("STARTUP_POWER_CONFIG_KEY_TABLE must have unique keys")
        .map(|r| r.1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardianCliSubcommand {
    SealBedrock,
    Status,
    RenderSystemd,
    RenderOpenwrt,
    RenderLaunchd,
    Install,
    Run,
}

// @table:protocols id=ha_operators.guardian_cli_subcommand_wire object=GuardianCliSubcommand module=server_wire_op direction=inbound protocol=guardian-cli-subcommand-wire
pub const GUARDIAN_CLI_SUBCOMMAND_WIRE_TABLE: &[(&str, GuardianCliSubcommand)] = &[
    ("seal-bedrock", GuardianCliSubcommand::SealBedrock),
    ("status", GuardianCliSubcommand::Status),
    ("render-systemd", GuardianCliSubcommand::RenderSystemd),
    ("render-openwrt", GuardianCliSubcommand::RenderOpenwrt),
    ("render-launchd", GuardianCliSubcommand::RenderLaunchd),
    ("install", GuardianCliSubcommand::Install),
    ("run", GuardianCliSubcommand::Run),
];

pub fn parse_guardian_cli_subcommand(sub: &str) -> Option<GuardianCliSubcommand> {
    appsdk_table_engine::find_rule(GUARDIAN_CLI_SUBCOMMAND_WIRE_TABLE, |r| r.0 == sub)
        .expect("GUARDIAN_CLI_SUBCOMMAND_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.node_sse_events_path_wire object=NodeSseEventsPath module=server_wire_op direction=inbound protocol=node-sse-events-path-wire
pub const NODE_SSE_EVENTS_PATH_WIRE_TABLE: &[(&str, bool)] = &[
    ("api/events", true),
    ("acp/events", true),
];

pub fn is_node_sse_events_path(clean_rest: &str) -> bool {
    appsdk_table_engine::find_rule(NODE_SSE_EVENTS_PATH_WIRE_TABLE, |r| r.0 == clean_rest)
        .expect("NODE_SSE_EVENTS_PATH_WIRE_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.file_ext_mime_type_wire object=FileExtMimeType module=server_wire_op direction=outbound protocol=file-ext-mime-type-wire
pub const FILE_EXT_MIME_TYPE_WIRE_TABLE: &[(&str, &str)] = &[
    ("html", "text/html; charset=utf-8"),
    ("htm", "text/html; charset=utf-8"),
    ("md", "text/markdown; charset=utf-8"),
    ("markdown", "text/markdown; charset=utf-8"),
    ("mdx", "text/markdown; charset=utf-8"),
    ("txt", "text/plain; charset=utf-8"),
    ("log", "text/plain; charset=utf-8"),
    ("rs", "text/plain; charset=utf-8"),
    ("ts", "text/plain; charset=utf-8"),
    ("tsx", "text/plain; charset=utf-8"),
    ("js", "text/plain; charset=utf-8"),
    ("jsx", "text/plain; charset=utf-8"),
    ("mjs", "text/plain; charset=utf-8"),
    ("cjs", "text/plain; charset=utf-8"),
    ("py", "text/plain; charset=utf-8"),
    ("sh", "text/plain; charset=utf-8"),
    ("toml", "text/plain; charset=utf-8"),
    ("yaml", "text/plain; charset=utf-8"),
    ("yml", "text/plain; charset=utf-8"),
    ("css", "text/css; charset=utf-8"),
    ("csv", "text/csv; charset=utf-8"),
    ("json", "application/json; charset=utf-8"),
    ("jsonl", "application/json; charset=utf-8"),
    ("pdf", "application/pdf"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
    ("mp4", "video/mp4"),
    ("mov", "video/quicktime"),
    ("webm", "video/webm"),
    ("mp3", "audio/mpeg"),
    ("wav", "audio/wav"),
    ("m4a", "audio/mp4"),
    ("zip", "application/zip"),
    ("gz", "application/gzip"),
    ("tgz", "application/gzip"),
    ("doc", "application/msword"),
    (
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    ("xls", "application/vnd.ms-excel"),
    (
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    ("ppt", "application/vnd.ms-powerpoint"),
    (
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
];

pub fn lookup_file_mime_type_by_ext(ext: &str) -> &'static str {
    appsdk_table_engine::find_rule(FILE_EXT_MIME_TYPE_WIRE_TABLE, |r| r.0 == ext)
        .expect("FILE_EXT_MIME_TYPE_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
        .unwrap_or("application/octet-stream")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginRehearseAction {
    Begin,
    Complete,
}

// @table:protocols id=ha_operators.plugin_rehearse_action_wire object=PluginRehearseAction module=server_wire_op direction=inbound protocol=plugin-rehearse-action-wire
pub const PLUGIN_REHEARSE_ACTION_WIRE_TABLE: &[(&str, PluginRehearseAction)] = &[
    ("begin", PluginRehearseAction::Begin),
    ("complete", PluginRehearseAction::Complete),
];

pub fn parse_plugin_rehearse_action(raw: &str) -> Option<PluginRehearseAction> {
    appsdk_table_engine::find_rule(PLUGIN_REHEARSE_ACTION_WIRE_TABLE, |r| r.0 == raw)
        .expect("PLUGIN_REHEARSE_ACTION_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.closed_ticket_status_wire object=ClosedTicketStatus module=server_wire_op direction=inbound protocol=closed-ticket-status-wire
pub const CLOSED_TICKET_STATUS_WIRE_TABLE: &[(&str, bool)] = &[
    ("resolved", true),
    ("rejected", true),
    ("closed", true),
];

pub fn is_closed_ticket_status_wire(raw: &str) -> bool {
    appsdk_table_engine::find_rule(CLOSED_TICKET_STATUS_WIRE_TABLE, |r| {
        r.0.eq_ignore_ascii_case(raw)
    })
    .expect("CLOSED_TICKET_STATUS_WIRE_TABLE must have unique keys")
    .is_some_and(|r| r.1)
}

// @table:protocols id=ha_operators.ui_versioned_root_index_wire object=UiVersionedRootIndex module=server_wire_op direction=inbound protocol=ui-versioned-root-index-wire
pub const UI_VERSIONED_ROOT_INDEX_WIRE_TABLE: &[(&str, &str)] = &[
    ("v2/", "v2/index.html"),
    ("v3/", "v3/index.html"),
];

pub fn resolve_ui_versioned_root_index(raw_path: &str) -> Option<&'static str> {
    appsdk_table_engine::find_rule(UI_VERSIONED_ROOT_INDEX_WIRE_TABLE, |r| r.0 == raw_path)
        .expect("UI_VERSIONED_ROOT_INDEX_WIRE_TABLE must have unique keys")
        .map(|r| r.1)
}

// @table:protocols id=ha_operators.non_canonical_bundle_segment object=NonCanonicalBundleSegment module=server_wire_op direction=inbound protocol=non-canonical-bundle-segment
pub const NON_CANONICAL_BUNDLE_SEGMENT_TABLE: &[(&str, bool)] = &[
    ("", true),
    (".", true),
    ("..", true),
];

pub fn is_non_canonical_bundle_segment(segment: &str) -> bool {
    appsdk_table_engine::find_rule(NON_CANONICAL_BUNDLE_SEGMENT_TABLE, |r| r.0 == segment)
        .expect("NON_CANONICAL_BUNDLE_SEGMENT_TABLE must have unique keys")
        .is_some_and(|r| r.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave2_batch2_server_wire_tables() {
        assert!(is_cli_interactive_agent_role("explicit"));
        assert!(is_cli_interactive_agent_role("ceo"));
        assert!(!is_cli_interactive_agent_role("worker"));

        assert!(is_cli_global_project_alias("ceo"));
        assert!(is_cli_global_project_alias("global"));
        assert!(is_cli_global_project_alias("全局"));
        assert!(!is_cli_global_project_alias("proj-1"));

        assert!(is_cli_bug_dispatch_value_flag("-p"));
        assert!(is_cli_bug_dispatch_value_flag("--timeout"));
        assert!(!is_cli_bug_dispatch_value_flag("--wait"));

        assert!(is_cli_resolved_bug_status("resolved"));
        assert!(is_cli_resolved_bug_status("closed"));
        assert!(!is_cli_resolved_bug_status("open"));

        assert_eq!(
            parse_daemon_cli_action("rollback"),
            Some(DaemonCliAction::Rollback)
        );
        assert_eq!(parse_daemon_cli_action("unknown"), None);

        assert_eq!(
            parse_loopback_http_header("Transfer-Encoding"),
            Some(LoopbackHttpHeaderKind::TransferEncoding)
        );
        assert_eq!(
            normalize_node_role_override_wire("local_president"),
            Some("node_master")
        );
        assert_eq!(
            parse_macos_tcc_request_kind("screen_recording"),
            Some(MacosTccRequestKind::ScreenRecording)
        );
        assert!(is_guardian_ceo_url_config_key("ceoUrl"));
        assert!(is_guardian_ceo_url_config_key("ceo_url"));
        assert_eq!(
            parse_guardian_rollback_target("LKG"),
            Some(GuardianFailureAction::RollbackToLkg)
        );
        assert_eq!(
            parse_startup_power_config_key("ultraLowPower"),
            Some(StartupPowerConfigKeyKind::UltraLowPowerFlag)
        );
        assert_eq!(
            parse_guardian_cli_subcommand("seal-bedrock"),
            Some(GuardianCliSubcommand::SealBedrock)
        );
        assert!(is_node_sse_events_path("api/events"));
        assert!(is_node_sse_events_path("acp/events"));
        assert_eq!(
            lookup_file_mime_type_by_ext("jsonl"),
            "application/json; charset=utf-8"
        );
        assert_eq!(
            lookup_file_mime_type_by_ext("unknown"),
            "application/octet-stream"
        );
        assert_eq!(
            parse_plugin_rehearse_action("complete"),
            Some(PluginRehearseAction::Complete)
        );
        assert!(is_closed_ticket_status_wire("Rejected"));
        assert_eq!(
            resolve_ui_versioned_root_index("v2/"),
            Some("v2/index.html")
        );
        assert!(is_non_canonical_bundle_segment(".."));
        assert!(!is_non_canonical_bundle_segment("assets"));
    }
}
