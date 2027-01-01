//! SemVer compatibility and capability negotiation contracts between the
//! `mini-daemon` Zero-Logic Kernel and Sidecar / Wasm / Declarative plugins.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Current semantic version of the `mini-daemon` kernel binary.
pub const KERNEL_VERSION: &str = "0.1.0";
/// Current Sidecar/Wasm wire protocol major version (breaking changes bump major).
pub const KERNEL_PROTOCOL_MAJOR: u32 = 1;
/// Current Sidecar/Wasm wire protocol minor version (additive backwards-compatible changes).
pub const KERNEL_PROTOCOL_MINOR: u32 = 0;
/// Authoritative runtime policy version stamped onto newly committed checkpoints.
pub const CURRENT_POLICY_VERSION: &str = "policy-v2";
/// Authoritative runtime tool-schema version stamped onto newly committed checkpoints.
pub const CURRENT_TOOL_SCHEMA_VERSION: &str = "tool-schema-v2";

/// Parsed SemVer triple (`major.minor.patch`) for pure table/operator comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SemVer {
    pub const KERNEL: Self = Self {
        major: 0,
        minor: 1,
        patch: 0,
    };

    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self { major, minor, patch }
    }

    /// Parse a strict `MAJOR.MINOR.PATCH` string (optional leading `v`, optional `-pre`/`+build`).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
        let core = trimmed.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u32>().ok()?;
        let minor = parts.next()?.parse::<u32>().ok()?;
        let patch = parts.next()?.parse::<u32>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self { major, minor, patch })
    }
}

/// Embedded SemVer compatibility manifest declared inside every plugin bundle and handshake.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatManifest {
    #[serde(default = "default_protocol_major")]
    pub protocol_major: u32,
    #[serde(default = "default_protocol_minor")]
    pub protocol_minor: u32,
    #[serde(default = "default_min_kernel_compat")]
    pub min_kernel_compat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_kernel_compat: Option<String>,
    #[serde(default)]
    pub capability_set: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn default_protocol_major() -> u32 {
    KERNEL_PROTOCOL_MAJOR
}

fn default_protocol_minor() -> u32 {
    KERNEL_PROTOCOL_MINOR
}

fn default_min_kernel_compat() -> String {
    KERNEL_VERSION.to_string()
}

impl Default for CompatManifest {
    fn default() -> Self {
        Self {
            protocol_major: KERNEL_PROTOCOL_MAJOR,
            protocol_minor: KERNEL_PROTOCOL_MINOR,
            min_kernel_compat: KERNEL_VERSION.to_string(),
            max_kernel_compat: None,
            capability_set: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Handshake payload exchanged on `plugin.handshake` between Kernel and Sidecar plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatHandshake {
    pub plugin_id: String,
    pub plugin_version: String,
    pub kernel_version: String,
    pub protocol_major: u32,
    pub protocol_minor: u32,
    pub min_kernel_compat: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_kernel_compat: Option<String>,
    #[serde(default)]
    pub capability_set: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl CompatHandshake {
    pub fn for_plugin(
        plugin_id: impl Into<String>,
        plugin_version: impl Into<String>,
        manifest: &CompatManifest,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            plugin_version: plugin_version.into(),
            kernel_version: KERNEL_VERSION.to_string(),
            protocol_major: manifest.protocol_major,
            protocol_minor: manifest.protocol_minor,
            min_kernel_compat: manifest.min_kernel_compat.clone(),
            max_kernel_compat: manifest.max_kernel_compat.clone(),
            capability_set: manifest.capability_set.clone(),
            extra: BTreeMap::new(),
        }
    }
}

/// Deterministic compatibility negotiation verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatNegotiationStatus {
    Compatible,
    DegradedCapabilities,
    IncompatibleProtocolMajor,
    IncompatibleKernelVersion,
    MalformedVersion,
}

/// Full structured result of SemVer + capability negotiation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatNegotiationResult {
    pub compatible: bool,
    pub status: CompatNegotiationStatus,
    pub negotiated_protocol_major: u32,
    pub negotiated_protocol_minor: u32,
    pub kernel_version: String,
    #[serde(default)]
    pub granted_capabilities: Vec<String>,
    #[serde(default)]
    pub missing_capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}
