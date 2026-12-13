//! Shared client semantics and native-bridge contract for all HumanAgent clients
//! (Web, macOS, Android remote-UI, and future iOS/Windows/CLI shells).

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const CLIENT_BRIDGE_PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_DAEMON_PORT: u16 = 10086;
pub const DEFAULT_LOCAL_DAEMON_URL: &str = "http://127.0.0.1:10086";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientPlatform {
    Web,
    Macos,
    Android,
    Harmony,
    Ios,
    Windows,
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientMode {
    /// Client can supervise/connect to a local `humanagent-rs` daemon and also switch to remote nodes.
    LocalHostAndUi,
    /// Client is strictly a remote UI shell connecting to a remote `humanagent-rs` node (e.g. Android).
    RemoteUiOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCapabilities {
    pub remote_ui_only: bool,
    pub can_host_local_daemon: bool,
    pub supports_native_notifications: bool,
    pub supports_clipboard_images: bool,
    pub supports_endpoint_switcher: bool,
}

impl ClientCapabilities {
    pub fn for_platform(platform: ClientPlatform) -> Self {
        match platform {
            ClientPlatform::Macos => Self {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_native_notifications: true,
                supports_clipboard_images: true,
                supports_endpoint_switcher: true,
            },
            ClientPlatform::Harmony => Self {
                remote_ui_only: true,
                can_host_local_daemon: false,
                supports_native_notifications: false,
                supports_clipboard_images: false,
                supports_endpoint_switcher: true,
            },
            ClientPlatform::Android | ClientPlatform::Ios => Self {
                remote_ui_only: true,
                can_host_local_daemon: false,
                supports_native_notifications: true,
                supports_clipboard_images: true,
                supports_endpoint_switcher: true,
            },
            ClientPlatform::Windows => Self {
                remote_ui_only: false,
                can_host_local_daemon: true,
                supports_native_notifications: true,
                supports_clipboard_images: true,
                supports_endpoint_switcher: true,
            },
            ClientPlatform::Web | ClientPlatform::Cli => Self {
                remote_ui_only: false,
                can_host_local_daemon: false,
                supports_native_notifications: false,
                supports_clipboard_images: true,
                supports_endpoint_switcher: true,
            },
        }
    }

    pub fn mode_for_platform(platform: ClientPlatform) -> ClientMode {
        if Self::for_platform(platform).remote_ui_only {
            ClientMode::RemoteUiOnly
        } else {
            ClientMode::LocalHostAndUi
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointProfile {
    pub id: String,
    pub label: String,
    pub base_url: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientBootstrapPayload {
    pub protocol_version: u32,
    pub platform: ClientPlatform,
    pub mode: ClientMode,
    pub capabilities: ClientCapabilities,
    pub active_endpoint: String,
    #[serde(default)]
    pub endpoints: Vec<EndpointProfile>,
}

impl ClientBootstrapPayload {
    pub fn new(platform: ClientPlatform, active_endpoint: String, endpoints: Vec<EndpointProfile>) -> Self {
        let capabilities = ClientCapabilities::for_platform(platform);
        let mode = ClientCapabilities::mode_for_platform(platform);
        Self {
            protocol_version: CLIENT_BRIDGE_PROTOCOL_VERSION,
            platform,
            mode,
            capabilities,
            active_endpoint,
            endpoints,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum BridgeCommand {
    Notify {
        title: String,
        body: String,
    },
    SwitchEndpoint {
        base_url: String,
    },
    OpenEndpointPicker,
    OpenExternal {
        url: String,
    },
    CheckUpdate,
    RestartLocalDaemon,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EndpointError {
    #[error("endpoint url is empty")]
    Empty,
    #[error("unsupported scheme: only http:// or https:// is allowed")]
    UnsupportedScheme,
}

/// Normalizes user-entered daemon addresses across all clients:
/// - `100.64.0.12` -> `http://100.64.0.12:10086`
/// - `192.168.1.8:10086/` -> `http://192.168.1.8:10086`
/// - `https://ha.example.com/` -> `https://ha.example.com`
pub fn normalize_daemon_url(raw: &str) -> Result<String, EndpointError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(EndpointError::Empty);
    }
    let with_scheme = if trimmed.contains("://") {
        if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
            return Err(EndpointError::UnsupportedScheme);
        }
        trimmed.to_string()
    } else if trimmed.contains(':') {
        format!("http://{trimmed}")
    } else {
        format!("http://{trimmed}:{DEFAULT_DAEMON_PORT}")
    };
    Ok(with_scheme.trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_lan_tailscale_and_https_endpoints() {
        assert_eq!(
            normalize_daemon_url("100.64.1.5").unwrap(),
            "http://100.64.1.5:10086"
        );
        assert_eq!(
            normalize_daemon_url("192.168.1.10:10086/").unwrap(),
            "http://192.168.1.10:10086"
        );
        assert_eq!(
            normalize_daemon_url("https://agent.example.com/").unwrap(),
            "https://agent.example.com"
        );
        assert_eq!(
            normalize_daemon_url("ftp://bad").unwrap_err(),
            EndpointError::UnsupportedScheme
        );
    }

    #[test]
    fn android_is_strictly_remote_ui_only_while_macos_hosts_local_daemon() {
        let android = ClientBootstrapPayload::new(
            ClientPlatform::Android,
            "http://100.64.1.5:10086".into(),
            vec![],
        );
        assert_eq!(android.mode, ClientMode::RemoteUiOnly);
        assert!(android.capabilities.remote_ui_only);
        assert!(!android.capabilities.can_host_local_daemon);

        let mac = ClientBootstrapPayload::new(
            ClientPlatform::Macos,
            DEFAULT_LOCAL_DAEMON_URL.into(),
            vec![],
        );
        assert_eq!(mac.mode, ClientMode::LocalHostAndUi);
        assert!(!mac.capabilities.remote_ui_only);
        assert!(mac.capabilities.can_host_local_daemon);
    }

    #[test]
    fn harmony_bootstrap_uses_exact_platform_key_and_remote_capabilities() {
        let bootstrap = ClientBootstrapPayload::new(
            ClientPlatform::Harmony,
            "https://ha.example.com".into(),
            vec![],
        );
        assert_eq!(serde_json::to_value(bootstrap.platform).unwrap(), "harmony");
        assert_eq!(bootstrap.mode, ClientMode::RemoteUiOnly);
        assert!(bootstrap.capabilities.remote_ui_only);
        assert!(!bootstrap.capabilities.can_host_local_daemon);
        assert!(!bootstrap.capabilities.supports_native_notifications);
        assert!(!bootstrap.capabilities.supports_clipboard_images);
        assert!(bootstrap.capabilities.supports_endpoint_switcher);
    }
}
