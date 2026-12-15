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
    QqbotInboundRequest,
};
use ha_types::{AdmittedClusterRoute, AdmittedQqbotInbound, KernelError};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::Value;
use std::sync::Arc;

/// Adjudicates one inbound QQ Bot payload through `S9_QQBOT_INBOUND`.
pub fn admit_qqbot_inbound(
    rt: &KernelRuntime,
    payload: &QqbotInboundPayload,
) -> Result<AdmittedQqbotInbound, KernelError> {
    let (local_node_id, workspaces, peer_ids) = rt.qqbot_route_views();
    let req = QqbotInboundRequest {
        channel: "qqbot".to_string(),
        batch_id: payload.batch_id.clone(),
        sender_id: payload.sender_id.clone(),
        text: payload.text.clone(),
        attachments: payload
            .attachments
            .iter()
            .map(|att| QqbotInboundAttachmentMeta {
                path: att.path.clone(),
                filename: att.filename.clone(),
                content_type: att.content_type.clone(),
                size: att.size,
            })
            .collect(),
        failed_attachments: payload.failed_attachments.clone(),
        is_quote_reply: payload.is_quote_reply,
        quoted_address: payload.quoted_address.clone(),
        quoted_text: payload.quoted_text.clone(),
        local_node_id,
        workspaces,
        peer_ids,
    };

    s9_qqbot_inbound()
        .run(&(), req)
        .map_err(KernelError::Invalid)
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
        .run(&(), req)
        .map_err(KernelError::Invalid)
}

/// Authoritative S9 runtime QQ Bot inbound dispatch entrypoint, delegating channel reply,
/// HTTP/ZTerm relay, attachment reads, and chat broadcast to `qqbot.rs`.
pub async fn dispatch_qqbot_inbound_via_chip(
    rt: &Arc<KernelRuntime>,
    payload: QqbotInboundPayload,
) -> Result<Value, KernelError> {
    rt.qqbot_receive_inbound(payload).await
}

/// Authoritative S9 runtime cross-machine Ticket dispatch entrypoint, delegating cluster
/// state mutation, outbox persistence, and peer flush to `cluster/sync.rs`.
#[allow(clippy::too_many_arguments)]
pub fn dispatch_cross_machine_ticket_via_chip(
    rt: &Arc<KernelRuntime>,
    target_node_id: &str,
    origin_task_id: &str,
    project_id: &str,
    title: &str,
    directive: &str,
    kind: &str,
    bug_ids: &[String],
    parent_ticket_id: Option<String>,
    explicit_ticket_id: Option<String>,
) -> Result<Value, KernelError> {
    rt.dispatch_cross_machine_ticket(
        target_node_id,
        origin_task_id,
        project_id,
        title,
        directive,
        kind,
        bug_ids,
        parent_ticket_id,
        explicit_ticket_id,
    )
}
