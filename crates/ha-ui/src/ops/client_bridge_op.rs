//! Tier-0 Operator `O05 client_bridge_op`: Unified Multi-Client Host Bridge (`PROTOCOL_V1`).
//!
//! Single Rust source of truth for `window.__HA_CLIENT_BOOTSTRAP__` and native host `BridgeCommand`
//! across Web, macOS (`WKWebView`), iOS (`WKWebView`), Android (`JavascriptInterface`), and
//! HarmonyOS NEXT (`ArkWeb`), replacing `docs/ui/api/bridge.js` and `clients/shared-bridge/bridge.js`.

use serde::{Deserialize, Serialize};

pub const CLIENT_BRIDGE_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientPlatform {
    #[default]
    Web,
    #[serde(alias = "mac")]
    MacOs,
    Ios,
    Android,
    #[serde(rename = "harmony", alias = "harmonyos", alias = "openharmony")]
    Harmony,
}

impl ClientPlatform {
    pub fn parse_loose(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "macos" | "mac" => Self::MacOs,
            "ios" | "iphone" | "ipad" => Self::Ios,
            "android" => Self::Android,
            "harmony" | "harmonyos" | "openharmony" => Self::Harmony,
            _ => Self::Web,
        }
    }

    pub const fn is_mobile_native_shell(self) -> bool {
        matches!(self, Self::Ios | Self::Android | Self::Harmony)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCapabilities {
    #[serde(default)]
    pub remote_ui_only: bool,
    #[serde(default)]
    pub can_host_local_daemon: bool,
    #[serde(default)]
    pub supports_native_notifications: bool,
    #[serde(default = "default_true")]
    pub supports_clipboard_images: bool,
    #[serde(default = "default_true")]
    pub supports_endpoint_switcher: bool,
    #[serde(default)]
    pub supports_external_links: bool,
    #[serde(default)]
    pub supports_global_floating_window: bool,
    #[serde(default)]
    pub supports_inbound_share: bool,
}

const fn default_true() -> bool {
    true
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
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapEndpointEntry {
    pub id: String,
    pub label: String,
    pub base_url: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientBootstrap {
    #[serde(default = "default_protocol_v1")]
    pub protocol_version: u32,
    #[serde(default)]
    pub platform: ClientPlatform,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub capabilities: ClientCapabilities,
    #[serde(default)]
    pub active_endpoint: String,
    #[serde(default)]
    pub endpoints: Vec<BootstrapEndpointEntry>,
}

const fn default_protocol_v1() -> u32 {
    CLIENT_BRIDGE_PROTOCOL_VERSION
}

fn default_mode() -> String {
    "local-host-and-ui".to_string()
}

impl Default for ClientBootstrap {
    fn default() -> Self {
        Self {
            protocol_version: CLIENT_BRIDGE_PROTOCOL_VERSION,
            platform: ClientPlatform::Web,
            mode: default_mode(),
            capabilities: ClientCapabilities::default(),
            active_endpoint: String::new(),
            endpoints: Vec::new(),
        }
    }
}

/// Strongly typed `PROTOCOL_V1` command payloads dispatched to Swift / Kotlin / ArkTS thin shells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum BridgeCommand {
    Notify {
        title: String,
        body: String,
    },
    #[serde(rename_all = "camelCase")]
    SwitchEndpoint {
        base_url: String,
    },
    OpenEndpointPicker,
    OpenExternal {
        url: String,
    },
    RestartLocalDaemon,
    CheckUpdate,
    InstallDownloadedUpdate,
    #[serde(rename_all = "camelCase")]
    SyncCeoFloatingState {
        state_id: String,
        badge_count: u32,
        status_text: String,
    },
    ToggleGlobalFloatingWindow {
        enabled: bool,
    },
    SetAutoFloatOnExit {
        enabled: bool,
    },
    TakeInboundItem,
}

impl BridgeCommand {
    pub const fn action_name(&self) -> &'static str {
        match self {
            Self::Notify { .. } => "notify",
            Self::SwitchEndpoint { .. } => "switchEndpoint",
            Self::OpenEndpointPicker => "openEndpointPicker",
            Self::OpenExternal { .. } => "openExternal",
            Self::RestartLocalDaemon => "restartLocalDaemon",
            Self::CheckUpdate => "checkUpdate",
            Self::InstallDownloadedUpdate => "installDownloadedUpdate",
            Self::SyncCeoFloatingState { .. } => "syncCeoFloatingState",
            Self::ToggleGlobalFloatingWindow { .. } => "toggleGlobalFloatingWindow",
            Self::SetAutoFloatOnExit { .. } => "setAutoFloatOnExit",
            Self::TakeInboundItem => "takeInboundItem",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PlatformBridgeRule {
    action: &'static str,
    macos: bool,
    ios: bool,
    android: bool,
    harmony: bool,
}

/// Single capability matrix governing which `BridgeCommand` actions each native thin shell accepts.
const BRIDGE_ACTION_CAPABILITY_TABLE: &[PlatformBridgeRule] = &[
    PlatformBridgeRule { action: "notify", macos: true, ios: true, android: true, harmony: false },
    PlatformBridgeRule { action: "switchEndpoint", macos: true, ios: true, android: true, harmony: true },
    PlatformBridgeRule { action: "openEndpointPicker", macos: true, ios: true, android: true, harmony: true },
    PlatformBridgeRule { action: "openExternal", macos: true, ios: true, android: true, harmony: true },
    PlatformBridgeRule { action: "restartLocalDaemon", macos: true, ios: false, android: false, harmony: false },
    PlatformBridgeRule { action: "checkUpdate", macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "installDownloadedUpdate", macos: false, ios: false, android: true, harmony: false },
    PlatformBridgeRule { action: "syncCeoFloatingState", macos: false, ios: false, android: true, harmony: true },
    PlatformBridgeRule { action: "toggleGlobalFloatingWindow", macos: false, ios: false, android: true, harmony: true },
    PlatformBridgeRule { action: "setAutoFloatOnExit", macos: false, ios: false, android: false, harmony: true },
    PlatformBridgeRule { action: "takeInboundItem", macos: false, ios: true, android: false, harmony: true },
];

fn has_web_scheme(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let Some((scheme, rest)) = lower.split_once("://") else {
        return false;
    };
    !rest.is_empty() && (scheme == "http" || scheme == "https")
}

/// Checks whether `platform` supports `cmd` according to `BRIDGE_ACTION_CAPABILITY_TABLE` and `bootstrap`.
pub fn is_bridge_command_supported(bootstrap: &ClientBootstrap, cmd: &BridgeCommand) -> bool {
    if bootstrap.platform == ClientPlatform::Web {
        return false;
    }
    if matches!(
        cmd,
        BridgeCommand::SyncCeoFloatingState { .. }
            | BridgeCommand::ToggleGlobalFloatingWindow { .. }
            | BridgeCommand::SetAutoFloatOnExit { .. }
    ) && !bootstrap.capabilities.supports_global_floating_window
    {
        return false;
    }
    if matches!(cmd, BridgeCommand::TakeInboundItem) && !bootstrap.capabilities.supports_inbound_share {
        return false;
    }
    if let BridgeCommand::OpenExternal { url } = cmd {
        if !has_web_scheme(url) {
            return false;
        }
    }
    let name = cmd.action_name();
    let Some(rule) = appsdk_table_engine::find_rule(BRIDGE_ACTION_CAPABILITY_TABLE, |r| r.action == name)
        .ok()
        .flatten()
    else {
        return false;
    };
    match bootstrap.platform {
        ClientPlatform::Web => false,
        ClientPlatform::MacOs => rule.macos,
        ClientPlatform::Ios => rule.ios,
        ClientPlatform::Android => rule.android,
        ClientPlatform::Harmony => rule.harmony,
    }
}

/// Encodes a validated `BridgeCommand` into the exact JSON wire payload expected by Swift/Kotlin/ArkTS shells.
pub fn encode_bridge_command_json(
    bootstrap: &ClientBootstrap,
    cmd: &BridgeCommand,
) -> Result<String, String> {
    if !is_bridge_command_supported(bootstrap, cmd) {
        return Err(format!(
            "bridge action `{}` is not supported on {:?}",
            cmd.action_name(),
            bootstrap.platform
        ));
    }
    serde_json::to_string(cmd).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_protocol_v1_commands_and_enforces_harmony_and_ios_boundaries() {
        let harmony_boot = ClientBootstrap {
            protocol_version: 1,
            platform: ClientPlatform::Harmony,
            mode: "remote-ui-only".to_string(),
            capabilities: ClientCapabilities {
                remote_ui_only: true,
                supports_external_links: true,
                supports_global_floating_window: true,
                supports_inbound_share: true,
                ..ClientCapabilities::default()
            },
            active_endpoint: "100.88.14.22:10086".to_string(),
            endpoints: Vec::new(),
        };

        let sw = BridgeCommand::SwitchEndpoint {
            base_url: "100.88.14.39:10086".into(),
        };
        let json = encode_bridge_command_json(&harmony_boot, &sw).unwrap();
        assert_eq!(
            json,
            r#"{"action":"switchEndpoint","baseUrl":"100.88.14.39:10086"}"#
        );

        // Harmony does not host a local daemon
        assert!(
            encode_bridge_command_json(&harmony_boot, &BridgeCommand::RestartLocalDaemon).is_err()
        );

        // macOS supports RestartLocalDaemon
        let mac_boot = ClientBootstrap {
            platform: ClientPlatform::MacOs,
            ..ClientBootstrap::default()
        };
        assert!(encode_bridge_command_json(&mac_boot, &BridgeCommand::RestartLocalDaemon).is_ok());
    }
}
