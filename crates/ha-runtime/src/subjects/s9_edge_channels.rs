//! S9 Edge Channels runtime Subject (`S9_EDGE_CHANNELS`, layer `L3Peripheral`).
//!
//! Pure QQ Bot inbound dispatch (`S9_QQBOT_INBOUND`) and cluster node route
//! adjudication (`S9_CLUSTER_ROUTE`) execute through `ha_operators::subjects::s9_edge_channels`.
//! Channel persistence, attachment file reads, HTTP relay, and ZTerm outbox ownership
//! remain solely owned by `qqbot.rs` and `cluster/`.

use crate::qqbot::QqbotInboundPayload;
use crate::{KernelRuntime, OrchestrationGateway};
use ha_operators::subjects::s9_edge_channels::{
    s9_cluster_route, s9_qqbot_inbound, ClusterRouteRequest, QqbotInboundAttachmentMeta,
    QqbotInboundRequest, S9QqbotInboundContext, DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
    DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
};
use ha_types::{AdmittedClusterRoute, AdmittedQqbotInbound, KernelError, QqbotFailedAttachment};
use pipeline_runtime::ontology::CompositeChip;

/// Adjudicates one inbound QQ Bot payload through `S9_QQBOT_INBOUND`.
pub fn admit_qqbot_inbound(
    rt: &KernelRuntime,
    payload: &QqbotInboundPayload,
) -> Result<AdmittedQqbotInbound, KernelError> {
    let (local_node_id, workspaces, peer_ids) = rt.qqbot_route_views();
    let failed_attachments = payload
        .failed_attachments
        .iter()
        .map(|v| {
            serde_json::from_value::<QqbotFailedAttachment>(v.clone()).map_err(|e| {
                KernelError::Invalid(format!("invalid failedAttachments entry: {e}"))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let attachments: Vec<QqbotInboundAttachmentMeta> = payload
        .attachments
        .iter()
        .map(|att| QqbotInboundAttachmentMeta {
            path: att.path.clone(),
            filename: att.filename.clone(),
            content_type: att.content_type.clone(),
            size: att.size,
        })
        .collect();
    let ctx = S9QqbotInboundContext {
        policy: &DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
        local_node_id: &local_node_id,
        workspaces: &workspaces,
        peer_ids: &peer_ids,
        attachments: &attachments,
        failed_attachments: &failed_attachments,
        is_quote_reply: payload.is_quote_reply,
        quoted_address: payload.quoted_address.as_deref(),
        quoted_text: payload.quoted_text.as_deref(),
    };
    let req = QqbotInboundRequest {
        channel: "qqbot",
        batch_id: payload.batch_id.as_deref(),
        sender_id: &payload.sender_id,
        text: &payload.text,
    };

    let res = s9_qqbot_inbound()
        .run(&ctx, req)
        .map_err(KernelError::Invalid);
    res
}

/// Adjudicates one cluster target route through `S9_CLUSTER_ROUTE`.
pub fn admit_cluster_route(
    rt: &KernelRuntime,
    target_node_id: &str,
    topic: &str,
    require_known_peer: bool,
) -> Result<AdmittedClusterRoute, KernelError> {
    admit_cluster_route_with_options(rt, target_node_id, topic, require_known_peer, false)
}

/// Adjudicates one cluster target route through `S9_CLUSTER_ROUTE` with explicit offline-outbox policy.
pub fn admit_cluster_route_with_options(
    rt: &KernelRuntime,
    target_node_id: &str,
    topic: &str,
    require_known_peer: bool,
    durable_outbox_on_offline: bool,
) -> Result<AdmittedClusterRoute, KernelError> {
    let target_trimmed = target_node_id.trim();
    let (local_node_id, endpoint_url, peer_known, peer_online) = {
        let cluster = rt.read_cluster();
        let peer = cluster.peers.get(target_trimmed);
        let endpoint = peer
            .and_then(|p| p.endpoint_url.clone())
            .or_else(|| {
                if cluster.active_ceo_node_id.as_deref() == Some(target_trimmed) {
                    rt.configured_ceo_url()
                } else {
                    None
                }
            });
        (
            cluster.local_node_id.clone(),
            endpoint,
            peer.is_some(),
            peer.is_some_and(|p| p.online),
        )
    };

    let req = ClusterRouteRequest {
        local_node_id,
        target_node_id: target_trimmed.to_string(),
        topic: topic.to_string(),
        endpoint_url,
        peer_known,
        peer_online,
        require_known_peer,
        durable_outbox_on_offline,
    };

    s9_cluster_route()
        .run(&DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE, req)
        .map_err(KernelError::Invalid)
}
