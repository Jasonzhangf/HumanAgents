// @chip:circuit-pure
//! Pure table-driven domain types, taxonomy inference, global-registry write gate,
//! and layered merge (`Detected` + `AdminOverride`) for Network Node Management.

use appsdk_table_engine::find_rule;
use pipeline_runtime::operators::mux::mux2;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Single mutually-exclusive classification per node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeType {
    Storage,
    Router,
    Vps,
    Host,
    DevHost,
    Mobile,
}

/// Operating system / appliance platform attached to every node manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodePlatform {
    Macos,
    Linux,
    Windows,
    Android,
    Ios,
    Harmony,
    Openwrt,
    Nas,
    Unknown,
}

/// Multi-valued capability/service flags exposed by a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeServiceKind {
    Smb,
    Sftp,
    Webdav,
    S3,
    FileHub,
    Ssh,
    ZtermExec,
    Docker,
    Gpu,
    Browser,
    DevWorkspace,
}

/// 4-tier Agent execution capability level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTier {
    #[serde(alias = "remote_exec_only")]
    Tier0RemoteExecOnly,
    #[serde(alias = "thin_agent")]
    Tier1ThinAgent,
    #[serde(alias = "full_agent")]
    Tier2FullAgent,
    #[serde(alias = "dev_cluster_member")]
    Tier3DevClusterMember,
}

/// Transport protocol supported by a storage node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageProtocol {
    LocalMount,
    Smb,
    Sftp,
    Webdav,
    S3,
    ZtermFileHub,
}

/// Non-sensitive storage capability descriptor. Credentials live solely in `MachineVault`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageServiceSpec {
    #[serde(default)]
    pub protocols: Vec<StorageProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    #[serde(default = "default_true")]
    pub writable: bool,
    /// Lower integer means higher auto-selection priority when no default is configured.
    #[serde(default = "default_storage_priority")]
    pub priority: u32,
}

fn default_true() -> bool {
    true
}

fn default_storage_priority() -> u32 {
    100
}

impl Default for StorageServiceSpec {
    fn default() -> Self {
        Self {
            protocols: Vec::new(),
            endpoint: None,
            root_path: None,
            mount_hint: None,
            total_bytes: None,
            free_bytes: None,
            writable: true,
            priority: default_storage_priority(),
        }
    }
}

/// Self-reported or probed capability manifest for a node (`Detected` layer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeCapabilityManifest {
    pub platform: NodePlatform,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_node_type: Option<NodeType>,
    #[serde(default)]
    pub services: Vec<NodeServiceKind>,
    pub agent_tier: AgentTier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_spec: Option<StorageServiceSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probed_at_ms: Option<u64>,
}

/// Admin-managed persistent override layer (`AdminOverride`). Survives node reconnects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeAdminOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_type: Option<NodeType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<NodePlatform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_services: Vec<NodeServiceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_spec: Option<StorageServiceSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_priority: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dev_groups: Vec<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub draining: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<u64>,
}

/// Manually registered Tier 0 node (e.g., OpenWrt router, NAS appliance, SSH-only VPS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualNodeEntry {
    pub node_id: String,
    pub display_name: String,
    pub node_type: NodeType,
    pub platform: NodePlatform,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_port: Option<u16>,
    #[serde(default)]
    pub services: Vec<NodeServiceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_spec: Option<StorageServiceSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub last_online: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probe_error: Option<String>,
}

/// Live detected facts passed into `merge_node_detected_and_override`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedNodeFacts {
    pub display_name: String,
    pub os_hint: String,
    pub online: bool,
    pub has_human_agent: bool,
    pub has_dev_workspace: bool,
    pub is_manual: bool,
    pub manifest: Option<NodeCapabilityManifest>,
    pub latency_ms: Option<u64>,
    pub last_probed_at_ms: Option<u64>,
}

/// Authoritative merged view combining `Detected` live facts with `AdminOverride`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergedNodeRecord {
    pub node_id: String,
    pub display_name: String,
    pub node_type: NodeType,
    pub platform: NodePlatform,
    pub services: Vec<NodeServiceKind>,
    pub agent_tier: AgentTier,
    pub online: bool,
    pub has_human_agent: bool,
    pub is_manual: bool,
    pub has_override: bool,
    pub archived: bool,
    #[serde(default)]
    pub draining: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_spec: Option<StorageServiceSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dev_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_probed_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalMutationGateDecision {
    Allow,
    Deny { reason: &'static str },
}

// @table:decisions object=NodePlatformInference module=node_registry_op
const PLATFORM_INFERENCE_TABLE: &[(&str, NodePlatform)] = &[
    ("macos", NodePlatform::Macos),
    ("darwin", NodePlatform::Macos),
    ("windows", NodePlatform::Windows),
    ("win32", NodePlatform::Windows),
    ("openwrt", NodePlatform::Openwrt),
    ("lede", NodePlatform::Openwrt),
    ("android", NodePlatform::Android),
    ("ios", NodePlatform::Ios),
    ("iphone", NodePlatform::Ios),
    ("harmony", NodePlatform::Harmony),
    ("openharmony", NodePlatform::Harmony),
    ("truenas", NodePlatform::Nas),
    ("synology", NodePlatform::Nas),
    ("qnap", NodePlatform::Nas),
    ("unraid", NodePlatform::Nas),
    ("nas", NodePlatform::Nas),
    ("linux", NodePlatform::Linux),
];

pub fn infer_node_platform(raw_os: &str) -> NodePlatform {
    let lower = raw_os.trim().to_ascii_lowercase();
    appsdk_table_engine::decide(
        &PLATFORM_INFERENCE_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| lower.contains(r.0),
        |r| Ok(r.1),
    )
    .expect("PLATFORM_INFERENCE_TABLE evaluation must succeed")
    .into_iter()
    .next()
    .unwrap_or(NodePlatform::Unknown)
}

struct DefaultNodeTypeRule {
    platform: Option<NodePlatform>,
    has_storage_service: Option<bool>,
    has_human_agent: Option<bool>,
    has_dev_workspace: Option<bool>,
    node_type: NodeType,
}

// @table:decisions object=DefaultNodeType module=node_registry_op
const DEFAULT_NODE_TYPE_TABLE: &[DefaultNodeTypeRule] = &[
    DefaultNodeTypeRule {
        platform: Some(NodePlatform::Openwrt),
        has_storage_service: None,
        has_human_agent: None,
        has_dev_workspace: None,
        node_type: NodeType::Router,
    },
    DefaultNodeTypeRule {
        platform: Some(NodePlatform::Nas),
        has_storage_service: None,
        has_human_agent: None,
        has_dev_workspace: None,
        node_type: NodeType::Storage,
    },
    DefaultNodeTypeRule {
        platform: Some(NodePlatform::Android),
        has_storage_service: None,
        has_human_agent: None,
        has_dev_workspace: None,
        node_type: NodeType::Mobile,
    },
    DefaultNodeTypeRule {
        platform: Some(NodePlatform::Ios),
        has_storage_service: None,
        has_human_agent: None,
        has_dev_workspace: None,
        node_type: NodeType::Mobile,
    },
    DefaultNodeTypeRule {
        platform: Some(NodePlatform::Harmony),
        has_storage_service: None,
        has_human_agent: None,
        has_dev_workspace: None,
        node_type: NodeType::Mobile,
    },
    DefaultNodeTypeRule {
        platform: None,
        has_storage_service: Some(true),
        has_human_agent: Some(false),
        has_dev_workspace: None,
        node_type: NodeType::Storage,
    },
    DefaultNodeTypeRule {
        platform: None,
        has_storage_service: None,
        has_human_agent: Some(true),
        has_dev_workspace: Some(true),
        node_type: NodeType::DevHost,
    },
    DefaultNodeTypeRule {
        platform: Some(NodePlatform::Linux),
        has_storage_service: None,
        has_human_agent: Some(false),
        has_dev_workspace: None,
        node_type: NodeType::Vps,
    },
    DefaultNodeTypeRule {
        platform: None,
        has_storage_service: None,
        has_human_agent: None,
        has_dev_workspace: None,
        node_type: NodeType::Host,
    },
];

pub fn infer_default_node_type(
    platform: NodePlatform,
    has_storage_service: bool,
    has_human_agent: bool,
    has_dev_workspace: bool,
) -> NodeType {
    appsdk_table_engine::decide(
        &DEFAULT_NODE_TYPE_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.platform.is_none_or(|p| p == platform)
                && r.has_storage_service.is_none_or(|v| v == has_storage_service)
                && r.has_human_agent.is_none_or(|v| v == has_human_agent)
                && r.has_dev_workspace.is_none_or(|v| v == has_dev_workspace)
        },
        |r| Ok(r.node_type),
    )
    .expect("DEFAULT_NODE_TYPE_TABLE evaluation must succeed")
    .into_iter()
    .next()
    .unwrap_or(NodeType::Host)
}

struct GlobalMutationGateRule {
    is_active_ceo_self: bool,
    has_designated_active_ceo: bool,
    decision: GlobalMutationGateDecision,
}

// @table:decisions object=GlobalRegistryMutationGate module=node_registry_op
const GLOBAL_REGISTRY_MUTATION_GATE_TABLE: &[GlobalMutationGateRule] = &[
    GlobalMutationGateRule {
        is_active_ceo_self: true,
        has_designated_active_ceo: true,
        decision: GlobalMutationGateDecision::Allow,
    },
    GlobalMutationGateRule {
        is_active_ceo_self: true,
        has_designated_active_ceo: false,
        decision: GlobalMutationGateDecision::Allow,
    },
    GlobalMutationGateRule {
        is_active_ceo_self: false,
        has_designated_active_ceo: false,
        decision: GlobalMutationGateDecision::Allow,
    },
    GlobalMutationGateRule {
        is_active_ceo_self: false,
        has_designated_active_ceo: true,
        decision: GlobalMutationGateDecision::Deny {
            reason: "global_registry_read_only_on_node_master: Active CEO is designated on another node",
        },
    },
];

pub fn check_global_registry_mutation_gate(
    is_active_ceo_self: bool,
    has_designated_active_ceo: bool,
) -> GlobalMutationGateDecision {
    find_rule(GLOBAL_REGISTRY_MUTATION_GATE_TABLE, |r| {
        r.is_active_ceo_self == is_active_ceo_self
            && r.has_designated_active_ceo == has_designated_active_ceo
    })
    .expect("GLOBAL_REGISTRY_MUTATION_GATE_TABLE rules must be disjoint")
    .expect("GLOBAL_REGISTRY_MUTATION_GATE_TABLE is total")
    .decision
}

// @table:decisions object=NodeServiceStorageClass module=node_registry_op
const STORAGE_SERVICE_FLAG_TABLE: &[(NodeServiceKind, bool)] = &[
    (NodeServiceKind::Smb, true),
    (NodeServiceKind::Sftp, true),
    (NodeServiceKind::Webdav, true),
    (NodeServiceKind::S3, true),
    (NodeServiceKind::FileHub, true),
    (NodeServiceKind::Ssh, false),
    (NodeServiceKind::ZtermExec, false),
    (NodeServiceKind::Docker, false),
    (NodeServiceKind::Gpu, false),
    (NodeServiceKind::Browser, false),
    (NodeServiceKind::DevWorkspace, false),
];

pub fn is_storage_service_kind(service: NodeServiceKind) -> bool {
    find_rule(STORAGE_SERVICE_FLAG_TABLE, |r| r.0 == service)
        .expect("STORAGE_SERVICE_FLAG_TABLE rules must be disjoint")
        .expect("STORAGE_SERVICE_FLAG_TABLE covers every NodeServiceKind")
        .1
}

// @table:decisions object=PlatformMaxAgentTier module=node_registry_op
const PLATFORM_MAX_AGENT_TIER_TABLE: &[(NodePlatform, AgentTier)] = &[
    (NodePlatform::Macos, AgentTier::Tier3DevClusterMember),
    (NodePlatform::Linux, AgentTier::Tier3DevClusterMember),
    (NodePlatform::Windows, AgentTier::Tier3DevClusterMember),
    (NodePlatform::Android, AgentTier::Tier1ThinAgent),
    (NodePlatform::Ios, AgentTier::Tier1ThinAgent),
    (NodePlatform::Harmony, AgentTier::Tier1ThinAgent),
    (NodePlatform::Openwrt, AgentTier::Tier1ThinAgent),
    (NodePlatform::Nas, AgentTier::Tier1ThinAgent),
    (NodePlatform::Unknown, AgentTier::Tier0RemoteExecOnly),
];

pub fn max_allowed_agent_tier(platform: NodePlatform) -> AgentTier {
    find_rule(PLATFORM_MAX_AGENT_TIER_TABLE, |r| r.0 == platform)
        .expect("PLATFORM_MAX_AGENT_TIER_TABLE rules must be disjoint")
        .expect("PLATFORM_MAX_AGENT_TIER_TABLE covers every NodePlatform")
        .1
}

/// Deterministically merges live `Detected` telemetry with persistent `AdminOverride`.
pub fn merge_node_detected_and_override(
    node_id: &str,
    detected: &DetectedNodeFacts,
    admin_override: Option<&NodeAdminOverride>,
) -> MergedNodeRecord {
    let manifest = detected.manifest.as_ref();
    let detected_platform = manifest
        .map(|m| m.platform)
        .unwrap_or_else(|| infer_node_platform(&detected.os_hint));
    let platform = admin_override
        .and_then(|o| o.platform)
        .unwrap_or(detected_platform);

    let mut service_set: BTreeSet<NodeServiceKind> = BTreeSet::new();
    service_set.extend(manifest.into_iter().flat_map(|m| m.services.iter().copied()));
    service_set.extend(
        admin_override
            .into_iter()
            .flat_map(|o| o.pinned_services.iter().copied()),
    );
    let services: Vec<NodeServiceKind> = service_set.into_iter().collect();

    let has_storage_service = services.iter().copied().any(is_storage_service_kind)
        || admin_override.and_then(|o| o.storage_spec.as_ref()).is_some()
        || manifest.and_then(|m| m.storage_spec.as_ref()).is_some();

    let inferred_type = manifest
        .and_then(|m| m.suggested_node_type)
        .unwrap_or_else(|| {
            infer_default_node_type(
                platform,
                has_storage_service,
                detected.has_human_agent,
                detected.has_dev_workspace,
            )
        });
    let node_type = admin_override
        .and_then(|o| o.node_type)
        .unwrap_or(inferred_type);

    let display_name = admin_override
        .and_then(|o| o.display_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(detected.display_name.as_str())
        .to_string();

    let agent_tier = manifest
        .map(|m| m.agent_tier)
        .unwrap_or_else(|| {
            mux2(
                detected.has_human_agent,
                AgentTier::Tier2FullAgent,
                AgentTier::Tier0RemoteExecOnly,
            )
        });

    let base_storage = admin_override
        .and_then(|o| o.storage_spec.clone())
        .or_else(|| manifest.and_then(|m| m.storage_spec.clone()));
    let storage_spec = base_storage.map(|mut spec| {
        // Preserve live capacity from detected manifest when override does not explicitly set it.
        let det_spec = manifest.and_then(|m| m.storage_spec.as_ref());
        spec.total_bytes = spec.total_bytes.or_else(|| det_spec.and_then(|d| d.total_bytes));
        spec.free_bytes = spec.free_bytes.or_else(|| det_spec.and_then(|d| d.free_bytes));
        spec.priority = admin_override
            .and_then(|o| o.storage_priority)
            .unwrap_or(spec.priority);
        spec
    });

    let probe_latency_ms = detected
        .latency_ms
        .or_else(|| manifest.and_then(|m| m.probe_latency_ms));
    let last_probed_at_ms = detected
        .last_probed_at_ms
        .or_else(|| manifest.and_then(|m| m.last_probed_at_ms));

    MergedNodeRecord {
        node_id: node_id.to_string(),
        display_name,
        node_type,
        platform,
        services,
        agent_tier,
        online: detected.online,
        has_human_agent: detected.has_human_agent,
        is_manual: detected.is_manual,
        has_override: admin_override.is_some(),
        archived: admin_override.is_some_and(|o| o.archived),
        draining: admin_override.is_some_and(|o| o.draining),
        note: admin_override.and_then(|o| o.note.clone()),
        storage_spec,
        dev_groups: admin_override
            .map(|o| o.dev_groups.clone())
            .unwrap_or_default(),
        probe_latency_ms,
        last_probed_at_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taxonomy_inference_and_layered_merge_preserve_admin_overrides() {
        assert_eq!(infer_node_platform("darwin"), NodePlatform::Macos);
        assert_eq!(infer_node_platform("OpenWrt 23.05"), NodePlatform::Openwrt);
        assert_eq!(infer_node_platform("TrueNAS SCALE"), NodePlatform::Nas);
        assert_eq!(infer_node_platform("ubuntu-linux"), NodePlatform::Linux);

        assert_eq!(
            infer_default_node_type(NodePlatform::Openwrt, false, false, false),
            NodeType::Router
        );
        assert_eq!(
            infer_default_node_type(NodePlatform::Linux, false, true, true),
            NodeType::DevHost
        );
        assert_eq!(
            infer_default_node_type(NodePlatform::Linux, true, false, false),
            NodeType::Storage
        );
        assert_eq!(
            check_global_registry_mutation_gate(false, true),
            GlobalMutationGateDecision::Deny {
                reason: "global_registry_read_only_on_node_master: Active CEO is designated on another node"
            }
        );
        assert_eq!(
            check_global_registry_mutation_gate(false, false),
            GlobalMutationGateDecision::Allow
        );

        let detected = DetectedNodeFacts {
            display_name: "nas-box".into(),
            os_hint: "linux".into(),
            online: true,
            has_human_agent: false,
            has_dev_workspace: false,
            is_manual: false,
            manifest: Some(NodeCapabilityManifest {
                platform: NodePlatform::Linux,
                suggested_node_type: None,
                services: vec![NodeServiceKind::Smb],
                agent_tier: AgentTier::Tier0RemoteExecOnly,
                storage_spec: Some(StorageServiceSpec {
                    protocols: vec![StorageProtocol::Smb],
                    free_bytes: Some(1_000_000),
                    priority: 50,
                    ..Default::default()
                }),
                probe_latency_ms: Some(12),
                last_probed_at_ms: Some(1234),
            }),
            latency_ms: Some(9),
            last_probed_at_ms: Some(2000),
        };
        let ov = NodeAdminOverride {
            node_type: Some(NodeType::Storage),
            platform: Some(NodePlatform::Nas),
            display_name: Some("T2S NAS".into()),
            pinned_services: vec![NodeServiceKind::FileHub],
            storage_priority: Some(10),
            note: Some("Primary archive".into()),
            ..Default::default()
        };
        let merged = merge_node_detected_and_override("nas-1", &detected, Some(&ov));
        assert_eq!(merged.display_name, "T2S NAS");
        assert_eq!(merged.node_type, NodeType::Storage);
        assert_eq!(merged.platform, NodePlatform::Nas);
        assert_eq!(merged.services, vec![NodeServiceKind::Smb, NodeServiceKind::FileHub]);
        assert_eq!(merged.storage_spec.as_ref().unwrap().priority, 10);
        assert_eq!(merged.storage_spec.as_ref().unwrap().free_bytes, Some(1_000_000));
        assert_eq!(merged.probe_latency_ms, Some(9));
        assert!(merged.has_override);
    }

    #[test]
    fn platform_tier_caps_enforce_mobile_and_openwrt_limits() {
        assert_eq!(max_allowed_agent_tier(NodePlatform::Openwrt), AgentTier::Tier1ThinAgent);
        assert_eq!(max_allowed_agent_tier(NodePlatform::Android), AgentTier::Tier1ThinAgent);
        assert_eq!(max_allowed_agent_tier(NodePlatform::Macos), AgentTier::Tier3DevClusterMember);
        assert_eq!(max_allowed_agent_tier(NodePlatform::Unknown), AgentTier::Tier0RemoteExecOnly);
    }
}
