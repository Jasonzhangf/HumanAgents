// @chip:circuit-pure
//! Pure table-driven Multi-Storage Pool resolution (3-level default routing, Fail-Closed)
//! and transport selection (`LocalMount -> Direct -> ZtermFileHub`).

use crate::node_registry_op::{StorageProtocol, StorageServiceSpec};
use ha_types::circuit_ops::mux2_lazy;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Account-wide storage routing configuration replicated via `ha.infra.sync.v1`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageRoutingPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_default_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub project_overrides: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub platform_protocol_preferences: BTreeMap<String, Vec<StorageProtocol>>,
}

/// Candidate storage node passed to pure default resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageCandidateNode {
    pub node_id: String,
    pub display_name: String,
    pub online: bool,
    pub archived: bool,
    pub storage_spec: Option<StorageServiceSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageResolutionScope {
    ProjectOverride,
    GlobalDefault,
    AutoSelected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageResolutionOutcome {
    pub node_id: String,
    pub display_name: String,
    pub scope: StorageResolutionScope,
    pub spec: StorageServiceSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "code")]
pub enum StorageResolutionError {
    ConfiguredDefaultOffline {
        node_id: String,
        scope: StorageResolutionScope,
    },
    NoOnlineStorageNode,
}

fn find_online_storage(
    nodes: &[StorageCandidateNode],
    node_id: &str,
) -> Option<(StorageCandidateNode, StorageServiceSpec)> {
    nodes
        .iter()
        .find(|n| n.node_id == node_id && n.online && !n.archived && n.storage_spec.is_some())
        .and_then(|n| n.storage_spec.clone().map(|spec| (n.clone(), spec)))
}

/// Resolves the default storage node strictly following:
/// 1. Project override (Fail-Closed if offline / missing / non-storage)
/// 2. Global default (Fail-Closed if offline / missing / non-storage)
/// 3. Auto-select highest-priority (lowest `priority` integer, tie-broken by `node_id`) online storage node.
pub fn resolve_default_storage_node(
    policy: &StorageRoutingPolicy,
    nodes: &[StorageCandidateNode],
    project_id: Option<&str>,
) -> Result<StorageResolutionOutcome, StorageResolutionError> {
    let project_target = project_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|pid| policy.project_overrides.get(pid))
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    mux2_lazy(
        project_target.is_some(),
        || {
            let tid = project_target.unwrap_or("");
            find_online_storage(nodes, tid)
                .map(|(n, spec)| StorageResolutionOutcome {
                    node_id: n.node_id,
                    display_name: n.display_name,
                    scope: StorageResolutionScope::ProjectOverride,
                    spec,
                })
                .ok_or_else(|| StorageResolutionError::ConfiguredDefaultOffline {
                    node_id: tid.to_string(),
                    scope: StorageResolutionScope::ProjectOverride,
                })
        },
        || {
            let global_target = policy
                .global_default_node_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            mux2_lazy(
                global_target.is_some(),
                || {
                    let gid = global_target.unwrap_or("");
                    find_online_storage(nodes, gid)
                        .map(|(n, spec)| StorageResolutionOutcome {
                            node_id: n.node_id,
                            display_name: n.display_name,
                            scope: StorageResolutionScope::GlobalDefault,
                            spec,
                        })
                        .ok_or_else(|| StorageResolutionError::ConfiguredDefaultOffline {
                            node_id: gid.to_string(),
                            scope: StorageResolutionScope::GlobalDefault,
                        })
                },
                || {
                    nodes
                        .iter()
                        .filter(|n| n.online && !n.archived && n.storage_spec.is_some())
                        .min_by(|a, b| {
                            let pa = a.storage_spec.as_ref().map(|s| s.priority).unwrap_or(u32::MAX);
                            let pb = b.storage_spec.as_ref().map(|s| s.priority).unwrap_or(u32::MAX);
                            pa.cmp(&pb).then_with(|| a.node_id.cmp(&b.node_id))
                        })
                        .and_then(|n| {
                            n.storage_spec.clone().map(|spec| StorageResolutionOutcome {
                                node_id: n.node_id.clone(),
                                display_name: n.display_name.clone(),
                                scope: StorageResolutionScope::AutoSelected,
                                spec,
                            })
                        })
                        .ok_or(StorageResolutionError::NoOnlineStorageNode)
                },
            )
        },
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageTransportFacts {
    pub local_mount_available: bool,
    pub direct_protocol: Option<StorageProtocol>,
    pub zterm_file_hub_available: bool,
    pub mount_hint: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageTransportKind {
    LocalMount,
    Direct,
    ZtermFileHub,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageTransportDecision {
    pub kind: StorageTransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<StorageProtocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_hint: Option<String>,
}

struct StorageTransportPriorityRule {
    local_mount_available: Option<bool>,
    has_direct_protocol: Option<bool>,
    zterm_file_hub_available: Option<bool>,
    kind: StorageTransportKind,
}

// @table:decisions object=StorageTransportPriority module=storage_pool_op
const STORAGE_TRANSPORT_PRIORITY_TABLE: &[StorageTransportPriorityRule] = &[
    StorageTransportPriorityRule {
        local_mount_available: Some(true),
        has_direct_protocol: None,
        zterm_file_hub_available: None,
        kind: StorageTransportKind::LocalMount,
    },
    StorageTransportPriorityRule {
        local_mount_available: Some(false),
        has_direct_protocol: Some(true),
        zterm_file_hub_available: None,
        kind: StorageTransportKind::Direct,
    },
    StorageTransportPriorityRule {
        local_mount_available: Some(false),
        has_direct_protocol: Some(false),
        zterm_file_hub_available: Some(true),
        kind: StorageTransportKind::ZtermFileHub,
    },
    StorageTransportPriorityRule {
        local_mount_available: Some(false),
        has_direct_protocol: Some(false),
        zterm_file_hub_available: Some(false),
        kind: StorageTransportKind::Unavailable,
    },
];

pub fn select_storage_transport(facts: &StorageTransportFacts) -> StorageTransportDecision {
    let has_direct = facts.direct_protocol.is_some();
    let kind = appsdk_table_engine::decide(
        &STORAGE_TRANSPORT_PRIORITY_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.local_mount_available.is_none_or(|v| v == facts.local_mount_available)
                && r.has_direct_protocol.is_none_or(|v| v == has_direct)
                && r.zterm_file_hub_available.is_none_or(|v| v == facts.zterm_file_hub_available)
        },
        |r| Ok(r.kind),
    )
    .expect("STORAGE_TRANSPORT_PRIORITY_TABLE evaluation must succeed")
    .into_iter()
    .next()
    .unwrap_or(StorageTransportKind::Unavailable);

    let protocol = appsdk_table_engine::find_rule(
        &[
            (StorageTransportKind::LocalMount, Some(StorageProtocol::LocalMount)),
            (StorageTransportKind::Direct, facts.direct_protocol),
            (StorageTransportKind::ZtermFileHub, Some(StorageProtocol::ZtermFileHub)),
            (StorageTransportKind::Unavailable, None),
        ],
        |r| r.0 == kind,
    )
    .expect("transport kind mapping unique")
    .and_then(|r| r.1);

    StorageTransportDecision {
        kind,
        protocol,
        mount_hint: facts.mount_hint.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, online: bool, priority: u32) -> StorageCandidateNode {
        StorageCandidateNode {
            node_id: id.into(),
            display_name: id.into(),
            online,
            archived: false,
            storage_spec: Some(StorageServiceSpec {
                protocols: vec![StorageProtocol::Smb, StorageProtocol::ZtermFileHub],
                mount_hint: Some("/Volumes/shared".into()),
                priority,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn default_storage_auto_selects_only_when_unset_and_fails_closed_when_offline() {
        let nodes = vec![node("nas-a", false, 10), node("nas-b", true, 50), node("nas-c", true, 20)];
        let auto = resolve_default_storage_node(&StorageRoutingPolicy::default(), &nodes, None).unwrap();
        assert_eq!(auto.node_id, "nas-c");
        assert_eq!(auto.scope, StorageResolutionScope::AutoSelected);

        let global_offline = StorageRoutingPolicy {
            global_default_node_id: Some("nas-a".into()),
            ..Default::default()
        };
        let err = resolve_default_storage_node(&global_offline, &nodes, None).unwrap_err();
        assert_eq!(
            err,
            StorageResolutionError::ConfiguredDefaultOffline {
                node_id: "nas-a".into(),
                scope: StorageResolutionScope::GlobalDefault,
            }
        );

        let mut proj_map = BTreeMap::new();
        proj_map.insert("proj-1".into(), "nas-b".into());
        let proj_policy = StorageRoutingPolicy {
            global_default_node_id: Some("nas-a".into()),
            project_overrides: proj_map,
            ..Default::default()
        };
        let ok = resolve_default_storage_node(&proj_policy, &nodes, Some("proj-1")).unwrap();
        assert_eq!(ok.node_id, "nas-b");
        assert_eq!(ok.scope, StorageResolutionScope::ProjectOverride);
    }

    #[test]
    fn transport_selector_prefers_local_mount_then_direct_then_file_hub() {
        let local = select_storage_transport(&StorageTransportFacts {
            local_mount_available: true,
            direct_protocol: Some(StorageProtocol::Smb),
            zterm_file_hub_available: true,
            mount_hint: Some("/Volumes/t2s".into()),
        });
        assert_eq!(local.kind, StorageTransportKind::LocalMount);
        assert_eq!(local.protocol, Some(StorageProtocol::LocalMount));

        let direct = select_storage_transport(&StorageTransportFacts {
            local_mount_available: false,
            direct_protocol: Some(StorageProtocol::Sftp),
            zterm_file_hub_available: true,
            mount_hint: Some("/Volumes/t2s".into()),
        });
        assert_eq!(direct.kind, StorageTransportKind::Direct);
        assert_eq!(direct.protocol, Some(StorageProtocol::Sftp));

        let hub = select_storage_transport(&StorageTransportFacts {
            local_mount_available: false,
            direct_protocol: None,
            zterm_file_hub_available: true,
            mount_hint: None,
        });
        assert_eq!(hub.kind, StorageTransportKind::ZtermFileHub);
        assert_eq!(hub.protocol, Some(StorageProtocol::ZtermFileHub));
    }
}
