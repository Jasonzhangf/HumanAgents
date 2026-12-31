//! Strongly-typed L3 Peripheral ontology ports for Subject `S9_EDGE_CHANNELS`
//! (QQ Bot inbound dispatch and cluster node routing).

use super::{non_empty, SubjectMintSeal};
use serde::{Deserialize, Serialize};

/// Strongly-typed failed inbound attachment record carried into `S9_QQBOT_INBOUND`,
/// matching the camelCase wire JSON shape (`ok`, `filename`, `contentType`, `error`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqbotFailedAttachment {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub filename: String,
    #[serde(default, alias = "content_type")]
    pub content_type: String,
    #[serde(default)]
    pub error: String,
}

/// Validated non-empty identity of one inbound edge-channel payload entering `S9_QQBOT_INBOUND`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EdgeInboundRef {
    channel: String,
    sender_id: String,
    batch_id: Option<String>,
}

impl EdgeInboundRef {
    pub fn new(channel: &str, sender_id: &str, batch_id: Option<&str>) -> Result<Self, String> {
        Ok(Self {
            channel: non_empty(channel, "channel")?,
            sender_id: non_empty(sender_id, "senderId")?,
            batch_id: batch_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
        })
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    pub fn sender_id(&self) -> &str {
        &self.sender_id
    }

    pub fn batch_id(&self) -> Option<&str> {
        self.batch_id.as_deref()
    }
}

/// Supported QQ Bot slash commands recognized by `S9_QQBOT_INBOUND`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QqbotSlashCommand {
    ListTargets,
    Status,
    Help,
}

impl QqbotSlashCommand {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ListTargets => "list_targets",
            Self::Status => "status",
            Self::Help => "help",
        }
    }
}

/// Dispatch route adjudicated by `S9_QQBOT_INBOUND`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QqbotDispatchRoute {
    SlashCommand {
        command: QqbotSlashCommand,
        raw_text: String,
    },
    RemoteNodeForward {
        machine_id: String,
        project_address: String,
        sender_header: String,
        body: String,
        forwarded_text: String,
    },
    LocalChatDeliver {
        agent_key: String,
        sender_header: String,
        body: String,
        assembled_prompt: String,
    },
    RejectInvalid {
        requested: String,
        reply_text: String,
    },
}

/// Structured sender identity attached to outbound QQ Bot messages so quote-replies
/// resolve directly to the originating agent/project/task without relying on text heuristics
/// or falling back to CEO.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QqbotOutboundSenderMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// Final admitted QQ Bot inbound dispatch plan emitted by `S9_QQBOT_INBOUND`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedQqbotInbound {
    inbound: EdgeInboundRef,
    route: QqbotDispatchRoute,
}

impl AdmittedQqbotInbound {
    pub fn mint(
        _seal: SubjectMintSeal,
        inbound: EdgeInboundRef,
        route: QqbotDispatchRoute,
    ) -> Self {
        Self { inbound, route }
    }

    pub fn inbound(&self) -> &EdgeInboundRef {
        &self.inbound
    }

    pub fn route(&self) -> &QqbotDispatchRoute {
        &self.route
    }

    pub fn into_parts(self) -> (EdgeInboundRef, QqbotDispatchRoute) {
        (self.inbound, self.route)
    }
}

/// Validated non-empty identity of one cluster node routing request entering `S9_CLUSTER_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClusterRouteRef {
    local_node_id: String,
    target_node_id: String,
    topic: String,
}

impl ClusterRouteRef {
    pub fn new(local_node_id: &str, target_node_id: &str, topic: &str) -> Result<Self, String> {
        Ok(Self {
            local_node_id: non_empty(local_node_id, "localNodeId")?,
            target_node_id: non_empty(target_node_id, "targetNodeId")?,
            topic: non_empty(topic, "clusterTopic")?,
        })
    }

    pub fn local_node_id(&self) -> &str {
        &self.local_node_id
    }

    pub fn target_node_id(&self) -> &str {
        &self.target_node_id
    }

    pub fn topic(&self) -> &str {
        &self.topic
    }
}

/// Transport strategy selected by `S9_CLUSTER_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClusterTransportPlan {
    DirectHttpWithZtermFallback {
        http_url: String,
        zterm_delivery_mode: &'static str,
    },
    ZtermRelay {
        delivery_mode: &'static str,
    },
    DurableOutboxQueue,
}

/// Final admitted cluster dispatch route emitted by `S9_CLUSTER_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedClusterRoute {
    route: ClusterRouteRef,
    http_url: Option<String>,
    transport: ClusterTransportPlan,
    peer_known: bool,
    peer_online: bool,
}

impl AdmittedClusterRoute {
    pub fn mint(
        _seal: SubjectMintSeal,
        route: ClusterRouteRef,
        http_url: Option<String>,
        transport: ClusterTransportPlan,
        peer_known: bool,
        peer_online: bool,
    ) -> Self {
        Self {
            route,
            http_url,
            transport,
            peer_known,
            peer_online,
        }
    }

    pub fn route(&self) -> &ClusterRouteRef {
        &self.route
    }

    pub fn http_url(&self) -> Option<&str> {
        self.http_url.as_deref()
    }

    pub fn transport(&self) -> &ClusterTransportPlan {
        &self.transport
    }

    pub fn peer_known(&self) -> bool {
        self.peer_known
    }

    pub fn peer_online(&self) -> bool {
        self.peer_online
    }
}

