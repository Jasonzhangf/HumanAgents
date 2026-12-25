//! Declarative shell-wrapping policy table for zTerm exec commands (zero-IO PDP).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ZTermShellKind {
    #[default]
    Posix,
    PowerShell,
}

impl ZTermShellKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Posix => "posix",
            Self::PowerShell => "powershell",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZTermCommandShape {
    SimpleSingleLine,
    MultilineOrComment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZTermCommandWrapMode {
    PassRaw,
    EvalBase64Posix,
    InvokeBase64PowerShell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZTermShellWrapPolicyRow {
    pub shell: ZTermShellKind,
    pub shape: ZTermCommandShape,
    pub wrap_mode: ZTermCommandWrapMode,
}

// @table:decisions object=ZTermExecCommand module=zterm_bridge_op
pub const ZTERM_SHELL_WRAP_POLICY_TABLE: &[ZTermShellWrapPolicyRow] = &[
    ZTermShellWrapPolicyRow {
        shell: ZTermShellKind::Posix,
        shape: ZTermCommandShape::SimpleSingleLine,
        wrap_mode: ZTermCommandWrapMode::PassRaw,
    },
    ZTermShellWrapPolicyRow {
        shell: ZTermShellKind::Posix,
        shape: ZTermCommandShape::MultilineOrComment,
        wrap_mode: ZTermCommandWrapMode::EvalBase64Posix,
    },
    ZTermShellWrapPolicyRow {
        shell: ZTermShellKind::PowerShell,
        shape: ZTermCommandShape::SimpleSingleLine,
        wrap_mode: ZTermCommandWrapMode::PassRaw,
    },
    ZTermShellWrapPolicyRow {
        shell: ZTermShellKind::PowerShell,
        shape: ZTermCommandShape::MultilineOrComment,
        wrap_mode: ZTermCommandWrapMode::InvokeBase64PowerShell,
    },
];

/// Transport strategy selected for `zterm exec` execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZTermExecMode {
    LocalDaemonCli,
    DirectPeerHttp,
    MultiPathCluster,
}

impl ZTermExecMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalDaemonCli => "local_daemon_cli",
            Self::DirectPeerHttp => "direct_peer_http",
            Self::MultiPathCluster => "multi_path_cluster",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZTermExecRouteRow {
    pub is_android: Option<bool>,
    pub daemon_available: Option<bool>,
    pub cli_available: Option<bool>,
    pub has_peer_http_endpoint: Option<bool>,
    pub has_cluster_route: Option<bool>,
    pub mode: Option<ZTermExecMode>,
    pub reason: &'static str,
}

/// Mutually exclusive and exhaustive routing policy for `zterm exec`:
/// - Desktop with live `zterm-daemon` and `zterm` CLI preserves `LocalDaemonCli`.
/// - Android (or desktop without daemon/CLI) prefers `DirectPeerHttp` (`POST /api/zterm/peer-exec`).
/// - Otherwise falls back to `MultiPathCluster` (UDP P2P / Tailscale / Relay / LAN router).
/// - Otherwise fails closed with `mode: None`.
// @table:decisions object=ZTermExecRoute module=zterm_bridge_op
pub const ZTERM_EXEC_ROUTE_TABLE: &[ZTermExecRouteRow] = &[
    ZTermExecRouteRow {
        is_android: Some(false),
        daemon_available: Some(true),
        cli_available: Some(true),
        has_peer_http_endpoint: None,
        has_cluster_route: None,
        mode: Some(ZTermExecMode::LocalDaemonCli),
        reason: "desktop_local_daemon_cli",
    },
    ZTermExecRouteRow {
        is_android: Some(true),
        daemon_available: None,
        cli_available: None,
        has_peer_http_endpoint: Some(true),
        has_cluster_route: None,
        mode: Some(ZTermExecMode::DirectPeerHttp),
        reason: "android_direct_peer_http",
    },
    ZTermExecRouteRow {
        is_android: Some(true),
        daemon_available: None,
        cli_available: None,
        has_peer_http_endpoint: Some(false),
        has_cluster_route: Some(true),
        mode: Some(ZTermExecMode::MultiPathCluster),
        reason: "android_multi_path_cluster",
    },
    ZTermExecRouteRow {
        is_android: Some(true),
        daemon_available: None,
        cli_available: None,
        has_peer_http_endpoint: Some(false),
        has_cluster_route: Some(false),
        mode: None,
        reason: "android_no_peer_endpoint",
    },
    ZTermExecRouteRow {
        is_android: Some(false),
        daemon_available: Some(false),
        cli_available: None,
        has_peer_http_endpoint: Some(true),
        has_cluster_route: None,
        mode: Some(ZTermExecMode::DirectPeerHttp),
        reason: "no_daemon_direct_peer_http",
    },
    ZTermExecRouteRow {
        is_android: Some(false),
        daemon_available: Some(true),
        cli_available: Some(false),
        has_peer_http_endpoint: Some(true),
        has_cluster_route: None,
        mode: Some(ZTermExecMode::DirectPeerHttp),
        reason: "no_cli_direct_peer_http",
    },
    ZTermExecRouteRow {
        is_android: Some(false),
        daemon_available: Some(false),
        cli_available: None,
        has_peer_http_endpoint: Some(false),
        has_cluster_route: Some(true),
        mode: Some(ZTermExecMode::MultiPathCluster),
        reason: "no_daemon_multi_path_cluster",
    },
    ZTermExecRouteRow {
        is_android: Some(false),
        daemon_available: Some(true),
        cli_available: Some(false),
        has_peer_http_endpoint: Some(false),
        has_cluster_route: Some(true),
        mode: Some(ZTermExecMode::MultiPathCluster),
        reason: "no_cli_multi_path_cluster",
    },
    ZTermExecRouteRow {
        is_android: Some(false),
        daemon_available: Some(false),
        cli_available: None,
        has_peer_http_endpoint: Some(false),
        has_cluster_route: Some(false),
        mode: None,
        reason: "no_daemon_or_peer_endpoint",
    },
    ZTermExecRouteRow {
        is_android: Some(false),
        daemon_available: Some(true),
        cli_available: Some(false),
        has_peer_http_endpoint: Some(false),
        has_cluster_route: Some(false),
        mode: None,
        reason: "no_cli_or_peer_endpoint",
    },
];

pub fn select_zterm_exec_route(
    is_android: bool,
    daemon_available: bool,
    cli_available: bool,
    has_peer_http_endpoint: bool,
    has_cluster_route: bool,
) -> Result<(Option<ZTermExecMode>, &'static str), String> {
    let row = appsdk_table_engine::find_rule(ZTERM_EXEC_ROUTE_TABLE, |r| {
        r.is_android.is_none_or(|v| v == is_android)
            && r.daemon_available.is_none_or(|v| v == daemon_available)
            && r.cli_available.is_none_or(|v| v == cli_available)
            && r.has_peer_http_endpoint.is_none_or(|v| v == has_peer_http_endpoint)
            && r.has_cluster_route.is_none_or(|v| v == has_cluster_route)
    })
    .map_err(|code| format!("ZTERM_EXEC_ROUTE_TABLE conflict: {code}"))?
    .ok_or_else(|| "ZTERM_EXEC_ROUTE_TABLE no match (TABLE_NO_MATCH)".to_string())?;
    Ok((row.mode, row.reason))
}
