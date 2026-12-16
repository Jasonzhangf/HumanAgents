//! Strongly-typed L3 Peripheral ontology ports for Subject `S9_EDGE_CHANNELS`
//! (QQ Bot inbound dispatch and cluster node routing).

use super::non_empty;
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

/// Final admitted QQ Bot inbound dispatch plan emitted by `S9_QQBOT_INBOUND`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedQqbotInbound {
    pub inbound: EdgeInboundRef,
    pub route: QqbotDispatchRoute,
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
    pub route: ClusterRouteRef,
    pub http_url: Option<String>,
    pub transport: ClusterTransportPlan,
    pub peer_known: bool,
    pub peer_online: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_inbound_ref_requires_channel_and_sender_and_trims() {
        assert!(EdgeInboundRef::new("  ", "user-1", None).is_err());
        assert!(EdgeInboundRef::new("qqbot", "  ", None).is_err());
        let r = EdgeInboundRef::new(" qqbot ", " u-123 ", Some("  ")).unwrap();
        assert_eq!(r.channel(), "qqbot");
        assert_eq!(r.sender_id(), "u-123");
        assert_eq!(r.batch_id(), None);

        let r2 = EdgeInboundRef::new("qqbot", "u-123", Some(" batch-1 ")).unwrap();
        assert_eq!(r2.batch_id(), Some("batch-1"));
    }

    #[test]
    fn cluster_route_ref_requires_non_empty_nodes_and_topic() {
        assert!(ClusterRouteRef::new(" ", "peer-1", "qqbot.inbound").is_err());
        assert!(ClusterRouteRef::new("local-1", " ", "qqbot.inbound").is_err());
        assert!(ClusterRouteRef::new("local-1", "peer-1", " ").is_err());
        let r = ClusterRouteRef::new(" mac-studio ", " homewrt ", " qqbot.inbound ").unwrap();
        assert_eq!(r.local_node_id(), "mac-studio");
        assert_eq!(r.target_node_id(), "homewrt");
        assert_eq!(r.topic(), "qqbot.inbound");
    }

    #[test]
    fn qqbot_failed_attachment_preserves_camel_case_wire_json() {
        let item = QqbotFailedAttachment {
            ok: false,
            filename: "shot.png".into(),
            content_type: "image/png".into(),
            error: "HTTP_404".into(),
        };
        let raw = serde_json::to_string(&item).unwrap();
        assert_eq!(
            raw,
            r#"{"ok":false,"filename":"shot.png","contentType":"image/png","error":"HTTP_404"}"#
        );
        let roundtrip: QqbotFailedAttachment = serde_json::from_str(&raw).unwrap();
        assert_eq!(roundtrip, item);
    }
}
