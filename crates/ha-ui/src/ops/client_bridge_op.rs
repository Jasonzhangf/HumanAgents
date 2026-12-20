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
}

impl Default for ClientBootstrap {
    fn default() -> Self {
        Self {
            protocol_version: CLIENT_BRIDGE_PROTOCOL_VERSION,
            platform: ClientPlatform::Web,
            mode: "local-host-and-ui".to_string(),
            capabilities: ClientCapabilities::default(),
            active_endpoint: String::new(),
            endpoints: Vec::new(),
        }
    }
}

/// Strongly typed `PROTOCOL_V1` command payloads dispatched to Swift / Kotlin / ArkTS thin shells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeCommand {
    SwitchEndpoint { base_url: String },
}

impl BridgeCommand {
    pub const fn action_name(&self) -> &'static str {
        match self {
            Self::SwitchEndpoint { .. } => "switchEndpoint",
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
    PlatformBridgeRule {
        action: "switchEndpoint",
        macos: true,
        ios: true,
        android: true,
        harmony: true,
    },
];

/// Checks whether `platform` supports `cmd` according to `BRIDGE_ACTION_CAPABILITY_TABLE` and `bootstrap`.
pub fn is_bridge_command_supported(bootstrap: &ClientBootstrap, cmd: &BridgeCommand) -> bool {
    if bootstrap.platform == ClientPlatform::Web || !bootstrap.capabilities.supports_endpoint_switcher {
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
        };
        let sw = BridgeCommand::SwitchEndpoint {
            base_url: "100.88.14.39:10086".into(),
        };
        assert!(is_bridge_command_supported(&harmony_boot, &sw));

        let web_boot = ClientBootstrap::default();
        assert!(!is_bridge_command_supported(&web_boot, &sw));
    }
}
