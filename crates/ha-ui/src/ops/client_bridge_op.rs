//! Tier-0 Operator `O05 client_bridge_op`: Unified Multi-Client Host Bridge (`PROTOCOL_V1`).
//!
//! Single Rust source of truth for `window.__HA_CLIENT_BOOTSTRAP__` and native host `BridgeCommand`
//! capability gating across Web, macOS (`WKWebView`), iOS (`WKWebView`), Android (`JavascriptInterface`),
//! and HarmonyOS NEXT (`ArkWeb`).

pub const CLIENT_BRIDGE_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClientPlatform {
    #[default]
    Web,
    MacOs,
    Ios,
    Android,
    Harmony,
}

// @table:protocols id=ha_ui.client_platform_wire object=ClientPlatform direction=inbound
const CLIENT_PLATFORM_WIRE_TABLE: &[(&str, ClientPlatform)] = &[
    ("web", ClientPlatform::Web),
    ("macos", ClientPlatform::MacOs),
    ("mac", ClientPlatform::MacOs),
    ("ios", ClientPlatform::Ios),
    ("iphone", ClientPlatform::Ios),
    ("ipad", ClientPlatform::Ios),
    ("android", ClientPlatform::Android),
    ("harmony", ClientPlatform::Harmony),
    ("harmonyos", ClientPlatform::Harmony),
    ("openharmony", ClientPlatform::Harmony),
];

impl ClientPlatform {
    pub fn parse_loose(raw: &str) -> Self {
        ha_types::table_match::find_alias_ci(
            CLIENT_PLATFORM_WIRE_TABLE,
            raw,
            "CLIENT_PLATFORM_WIRE_TABLE must have unique aliases",
        )
        .unwrap_or(Self::Web)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientCapabilities {
    pub remote_ui_only: bool,
    pub can_host_local_daemon: bool,
    pub supports_native_notifications: bool,
    pub supports_clipboard_images: bool,
    pub supports_endpoint_switcher: bool,
    pub supports_external_links: bool,
    pub supports_global_floating_window: bool,
    pub supports_inbound_share: bool,
    pub supports_storage_bridge: bool,
}

impl Default for ClientCapabilities {
    fn default() -> Self {
        Self {
            remote_ui_only: false,
            can_host_local_daemon: false,
            supports_native_notifications: false,
            supports_clipboard_images: true,
            supports_endpoint_switcher: true,
            supports_external_links: false,
            supports_global_floating_window: false,
            supports_inbound_share: false,
            supports_storage_bridge: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapEndpointEntry {
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientBootstrap {
    pub protocol_version: u32,
    pub platform: ClientPlatform,
    pub mode: String,
    pub capabilities: ClientCapabilities,
    pub active_endpoint: String,
    pub endpoints: Vec<BootstrapEndpointEntry>,
    pub app_version_name: Option<String>,
}

impl Default for ClientBootstrap {
    fn default() -> Self {
        Self { protocol_version: CLIENT_BRIDGE_PROTOCOL_VERSION, platform: ClientPlatform::Web, mode: "local-host-and-ui".to_string(), capabilities: ClientCapabilities::default(), active_endpoint: String::new(), endpoints: Vec::new(), app_version_name: None }
    }
}

/// Strongly typed `PROTOCOL_V1` command payloads dispatched to Swift / Kotlin / ArkTS thin shells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeCommand {
    SwitchEndpoint { base_url: String },
    RestartLocalDaemon,
    RequestStoragePermission,
    GetLocalKernelStatus,
    GetStorageStatus,
    GetSandboxStatus,
    InstallSandbox,
    ToggleSandbox { enabled: bool },
    UninstallSandbox,
    OpenPermissionSetup,
}

impl BridgeCommand {
    pub const fn action_name(&self) -> &'static str {
        match self {
            Self::SwitchEndpoint { .. } => "switchEndpoint",
            Self::RestartLocalDaemon => "restartLocalDaemon",
            Self::RequestStoragePermission => "requestStoragePermission",
            Self::GetLocalKernelStatus => "getLocalKernelStatus",
            Self::GetStorageStatus => "getStorageStatus",
            Self::GetSandboxStatus => "getSandboxStatus",
            Self::InstallSandbox => "installSandbox",
            Self::ToggleSandbox { .. } => "toggleSandbox",
            Self::UninstallSandbox => "uninstallSandbox",
            Self::OpenPermissionSetup => "openPermissionSetup",
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum BridgeCapGate {
    EndpointSwitcher,
    LocalDaemonHost,
    StorageBridge,
}

#[derive(Debug, Clone, Copy)]
struct PlatformBridgeRule {
    action: &'static str,
    cap_gate: BridgeCapGate,
    macos: bool,
    ios: bool,
    android: bool,
    harmony: bool,
}

/// Single capability matrix governing which `BridgeCommand` actions each native thin shell accepts.
const BRIDGE_ACTION_CAPABILITY_TABLE: &[PlatformBridgeRule] = &[
    PlatformBridgeRule { action: "switchEndpoint", cap_gate: BridgeCapGate::EndpointSwitcher, macos: true, ios: true, android: true, harmony: true },
    PlatformBridgeRule { action: "restartLocalDaemon", cap_gate: BridgeCapGate::LocalDaemonHost, macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "requestStoragePermission", cap_gate: BridgeCapGate::StorageBridge, macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "getLocalKernelStatus", cap_gate: BridgeCapGate::LocalDaemonHost, macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "getStorageStatus", cap_gate: BridgeCapGate::StorageBridge, macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "getSandboxStatus", cap_gate: BridgeCapGate::LocalDaemonHost, macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "installSandbox", cap_gate: BridgeCapGate::LocalDaemonHost, macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "toggleSandbox", cap_gate: BridgeCapGate::LocalDaemonHost, macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "uninstallSandbox", cap_gate: BridgeCapGate::LocalDaemonHost, macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "openPermissionSetup", cap_gate: BridgeCapGate::EndpointSwitcher, macos: false, ios: false, android: true, harmony: false },
];

/// Returns true when the bootstrap descriptor represents Android dual-mode local host + UI.
pub fn is_android_local_host_mode(bootstrap: &ClientBootstrap) -> bool {
    bootstrap.platform == ClientPlatform::Android
        && bootstrap.mode == "local-host-and-ui"
        && bootstrap.capabilities.can_host_local_daemon
        && !bootstrap.capabilities.remote_ui_only
}

/// Returns true when Android storage policy controls should be surfaced for the current client.
pub fn is_storage_bridge_client(bootstrap: &ClientBootstrap) -> bool {
    bootstrap.platform == ClientPlatform::Android || bootstrap.capabilities.supports_storage_bridge
}

/// Returns true when the client is strictly a remote-UI shell with no local daemon / model runtime.
pub fn is_remote_ui_only_client(bootstrap: &ClientBootstrap) -> bool {
    bootstrap.capabilities.remote_ui_only
        || matches!(bootstrap.platform, ClientPlatform::Harmony | ClientPlatform::Ios)
}

/// Returns true when the native client supports in-app OTA upgrade checks (Android APK updater).
pub fn supports_client_app_ota(bootstrap: &ClientBootstrap) -> bool {
    bootstrap.platform == ClientPlatform::Android
}

/// Checks whether `platform` supports `cmd` according to `BRIDGE_ACTION_CAPABILITY_TABLE` and `bootstrap`.
pub fn is_bridge_command_supported(bootstrap: &ClientBootstrap, cmd: &BridgeCommand) -> bool {
    if bootstrap.platform == ClientPlatform::Web {
        return false;
    }
    let name = cmd.action_name();
    let Some(rule) =
        appsdk_table_engine::find_rule(BRIDGE_ACTION_CAPABILITY_TABLE, |r| r.action == name)
            .ok()
            .flatten()
    else {
        return false;
    };
    let cap_ok = match rule.cap_gate {
        BridgeCapGate::EndpointSwitcher => bootstrap.capabilities.supports_endpoint_switcher,
        BridgeCapGate::LocalDaemonHost => bootstrap.capabilities.can_host_local_daemon,
        BridgeCapGate::StorageBridge => bootstrap.capabilities.supports_storage_bridge,
    };
    if !cap_ok {
        return false;
    }
    match bootstrap.platform {
        ClientPlatform::Web => false,
        ClientPlatform::MacOs => rule.macos,
        ClientPlatform::Ios => rule.ios,
        ClientPlatform::Android => rule.android,
        ClientPlatform::Harmony => rule.harmony,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_protocol_v1_endpoint_switch_across_native_platforms() {
        let harmony_boot = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::parse_loose("openharmony"),
            mode: "remote-ui-only".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: true,
                supports_endpoint_switcher: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "100.88.14.22:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: None,
        };
        let sw = BridgeCommand::SwitchEndpoint {
            base_url: "100.88.14.39:10086".into(),
        };
        assert!(is_bridge_command_supported(&harmony_boot, &sw));

        let web_boot = ClientBootstrap::default();
        assert!(!is_bridge_command_supported(&web_boot, &sw));
    }

    #[test]
    fn gates_android_local_daemon_and_storage_bridge_commands() {
        let android_boot = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::parse_loose("android"),
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_endpoint_switcher: true,
                supports_storage_bridge: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://127.0.0.1:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: None,
        };
        assert!(is_android_local_host_mode(&android_boot));
        assert!(is_storage_bridge_client(&android_boot));
        assert!(is_bridge_command_supported(&android_boot, &BridgeCommand::RestartLocalDaemon));
        assert!(is_bridge_command_supported(&android_boot, &BridgeCommand::RequestStoragePermission));
        assert!(is_bridge_command_supported(&android_boot, &BridgeCommand::GetLocalKernelStatus));
        assert!(is_bridge_command_supported(&android_boot, &BridgeCommand::GetStorageStatus));
        assert!(is_bridge_command_supported(
            &android_boot,
            &BridgeCommand::SwitchEndpoint {
                base_url: "http://100.88.14.22:10086".into()
            }
        ));

        // Android without storage/local capabilities must fail closed.
        let android_remote_only = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Android,
            mode: "remote-ui-only".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: true,
                can_host_local_daemon: false,
                supports_storage_bridge: false,
                supports_endpoint_switcher: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "http://100.88.14.22:10086".to_string(),
            endpoints: Vec::new(),
            app_version_name: None,
        };
        assert!(!is_android_local_host_mode(&android_remote_only));
        // Visible on Android platform even in remote-only mode, while bridge commands stay fail-closed.
        assert!(is_storage_bridge_client(&android_remote_only));
        assert!(!is_storage_bridge_client(&ClientBootstrap::default()));
        assert!(!is_bridge_command_supported(&android_remote_only, &BridgeCommand::RestartLocalDaemon));
        assert!(!is_bridge_command_supported(&android_remote_only, &BridgeCommand::RequestStoragePermission));
        assert!(!is_bridge_command_supported(&android_remote_only, &BridgeCommand::GetLocalKernelStatus));
        assert!(!is_bridge_command_supported(&android_remote_only, &BridgeCommand::GetStorageStatus));

        // Non-Android native platforms must deny Android-only daemon/storage commands even if flags are set.
        let harmony_boot = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Harmony,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                can_host_local_daemon: true,
                supports_storage_bridge: true,
                ..ClientCapabilities::default()
            },
            ..ClientBootstrap::default()
        };
        assert!(!is_bridge_command_supported(&harmony_boot, &BridgeCommand::RestartLocalDaemon));
        assert!(!is_bridge_command_supported(&harmony_boot, &BridgeCommand::RequestStoragePermission));
        assert!(!is_bridge_command_supported(&harmony_boot, &BridgeCommand::GetLocalKernelStatus));
        assert!(!is_bridge_command_supported(&harmony_boot, &BridgeCommand::GetStorageStatus));
    }

    #[test]
    fn classifies_remote_ui_only_and_client_ota_support_by_platform() {
        let harmony = ClientBootstrap {
            platform: ClientPlatform::Harmony,
            mode: "remote-ui-only".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: true,
                can_host_local_daemon: false,
                ..ClientCapabilities::default()
            },
            ..ClientBootstrap::default()
        };
        assert!(is_remote_ui_only_client(&harmony));
        assert!(!supports_client_app_ota(&harmony));

        let ios = ClientBootstrap {
            platform: ClientPlatform::Ios,
            mode: "remote-ui-only".to_string(),
            ..ClientBootstrap::default()
        };
        assert!(is_remote_ui_only_client(&ios));
        assert!(!supports_client_app_ota(&ios));

        let android = ClientBootstrap {
            platform: ClientPlatform::Android,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: false,
                can_host_local_daemon: true,
                ..ClientCapabilities::default()
            },
            ..ClientBootstrap::default()
        };
        assert!(!is_remote_ui_only_client(&android));
        assert!(supports_client_app_ota(&android));

        let macos = ClientBootstrap {
            platform: ClientPlatform::MacOs,
            ..ClientBootstrap::default()
        };
        assert!(!is_remote_ui_only_client(&macos));
        assert!(!supports_client_app_ota(&macos));

        let web = ClientBootstrap::default();
        assert!(!is_remote_ui_only_client(&web));
        assert!(!supports_client_app_ota(&web));
    }
}


#[cfg(test)]
mod client_platform_wire_table_tests {
    use super::*;

    #[test]
    fn client_platform_wire_table_roundtrips_aliases() {
        let cases = [
            ("web", ClientPlatform::Web),
            ("macos", ClientPlatform::MacOs),
            ("mac", ClientPlatform::MacOs),
            ("ios", ClientPlatform::Ios),
            ("iphone", ClientPlatform::Ios),
            ("ipad", ClientPlatform::Ios),
            ("android", ClientPlatform::Android),
            ("harmony", ClientPlatform::Harmony),
            ("harmonyos", ClientPlatform::Harmony),
            ("openharmony", ClientPlatform::Harmony),
        ];
        assert_eq!(CLIENT_PLATFORM_WIRE_TABLE.len(), cases.len());
        for (raw, expected) in cases {
            assert_eq!(ClientPlatform::parse_loose(raw), expected, "{raw}");
            assert_eq!(
                ha_types::table_match::find_alias_ci(
                    CLIENT_PLATFORM_WIRE_TABLE,
                    raw,
                    "CLIENT_PLATFORM_WIRE_TABLE must have unique aliases",
                ),
                Some(expected)
            );
        }
        assert_eq!(ClientPlatform::parse_loose("unknown"), ClientPlatform::Web);
    }
}
