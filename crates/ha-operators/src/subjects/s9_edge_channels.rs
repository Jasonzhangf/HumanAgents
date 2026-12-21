// @chip:circuit-pure
//! S9 Edge Channels (`QQBot` inbound dispatch + `ClusterNode` routing):
//! pure compile-time-typed `CompositeChip` pipelines.
//!
//! Two chips cover the S9 subject:
//! - `S9_QQBOT_INBOUND`: `ValidateQqbotInboundPayload -> ResolveQqbotInboundRoute`
//!   -> `AdmittedQqbotInbound`
//! - `S9_CLUSTER_ROUTE`: `ValidateClusterTarget -> AdjudicateClusterDispatch`
//!   -> `AdmittedClusterRoute`
//!
//! All discrete decisions delegate to `ha_operators::qqbot_op` and `appsdk_table_engine::find_rule`
//! tables. Zero IO and zero wall-clock/RNG side effects.

use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux};
use crate::qqbot_op::{
    parse_qq_slash_command, resolve_qqbot_route_pure, QqResolvedRoute, QqSlashCommandKind,
    QqWorkspaceRouteView,
};
use ha_types::{
    AdmittedClusterRoute, AdmittedQqbotInbound, ClusterRouteRef, ClusterTransportPlan,
    EdgeInboundRef, QqbotDispatchRoute, QqbotFailedAttachment, QqbotSlashCommand,
};

// ---------------------------------------------------------------------------
// 1. S9QqbotInboundChip: ValidateQqbotInboundPayload -> ResolveQqbotInboundRoute
// ---------------------------------------------------------------------------

/// Pure attachment metadata passed from inbound channel payloads into `S9_QQBOT_INBOUND`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QqbotInboundAttachmentMeta {
    pub path: String,
    pub filename: String,
    pub content_type: String,
    pub size: u64,
}

/// Cold routing views, attachments, quote metadata, and policy injected into `s9_qqbot_inbound`.
#[derive(Debug, Clone)]
pub struct S9QqbotInboundContext<'a> {
    pub policy: &'a S9QqbotInboundPolicyTable,
    pub local_node_id: &'a str,
    pub workspaces: &'a [QqWorkspaceRouteView],
    pub peer_ids: &'a [String],
    pub attachments: &'a [QqbotInboundAttachmentMeta],
    pub failed_attachments: &'a [QqbotFailedAttachment],
    pub is_quote_reply: bool,
    pub quoted_address: Option<&'a str>,
    pub quoted_text: Option<&'a str>,
}

/// Compact hot-port request (`<= 64B`) entering `S9_QQBOT_INBOUND`.
#[derive(Debug, Clone, Copy)]
pub struct QqbotInboundRequest<'a> {
    pub channel: &'a str,
    pub batch_id: Option<&'a str>,
    pub sender_id: &'a str,
    pub text: &'a str,
}

/// Port emitted after boundary validation of inbound identity, node scope, and non-empty payload.
#[derive(Debug, Clone)]
pub struct ValidatedQqbotInbound {
    pub inbound: EdgeInboundRef,
    pub text: String,
    pub local_node_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqbotResolvedRouteKind {
    LocalAgent,
    RemoteProject,
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QqbotInboundDisposition {
    SlashCommand,
    RemoteNodeForward,
    LocalChatDeliver,
    RejectInvalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QqbotInboundDispatchRule {
    pub has_slash_command: bool,
    pub route_kind: Option<QqbotResolvedRouteKind>,
    pub disposition: QqbotInboundDisposition,
}

// @table:decisions module=s9_edge_channels object=QqbotInboundDispatch
pub const QQBOT_INBOUND_DISPATCH_RULE_TABLE: &[QqbotInboundDispatchRule] = &[
    QqbotInboundDispatchRule {
        has_slash_command: true,
        route_kind: None,
        disposition: QqbotInboundDisposition::SlashCommand,
    },
    QqbotInboundDispatchRule {
        has_slash_command: false,
        route_kind: Some(QqbotResolvedRouteKind::RemoteProject),
        disposition: QqbotInboundDisposition::RemoteNodeForward,
    },
    QqbotInboundDispatchRule {
        has_slash_command: false,
        route_kind: Some(QqbotResolvedRouteKind::LocalAgent),
        disposition: QqbotInboundDisposition::LocalChatDeliver,
    },
    QqbotInboundDispatchRule {
        has_slash_command: false,
        route_kind: Some(QqbotResolvedRouteKind::NotFound),
        disposition: QqbotInboundDisposition::RejectInvalid,
    },
];

/// Cold policy table injected into `s9_qqbot_inbound` via `&S9QqbotInboundPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S9QqbotInboundPolicyTable {
    pub quoted_preview_max_chars: usize,
    pub dispatch_rules: &'static [QqbotInboundDispatchRule],
}

pub const DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE: S9QqbotInboundPolicyTable =
    S9QqbotInboundPolicyTable {
        quoted_preview_max_chars: 200,
        dispatch_rules: QQBOT_INBOUND_DISPATCH_RULE_TABLE,
    };

/// Step 1 (`s9_qqbot_inbound`): validates `EdgeInboundRef`, non-empty `local_node_id`,
/// and ensures at least text, attachments, or failed-attachment notices exist.
fn validate_qqbot_inbound_payload<'a>(
    ctx: &S9QqbotInboundContext<'a>,
    req: QqbotInboundRequest<'a>,
) -> Result<ValidatedQqbotInbound, String> {
    let inbound = EdgeInboundRef::new(req.channel, req.sender_id, req.batch_id)?;
    let local_node_id = ctx.local_node_id.trim();
    let Some(()) = (!local_node_id.is_empty()).then_some(()) else {
        return Err("localNodeId must not be empty".to_string());
    };
    let empty_payload = logic::and3(
        req.text.trim().is_empty(),
        ctx.attachments.is_empty(),
        ctx.failed_attachments.is_empty(),
    );
    let Some(()) = logic::not(empty_payload).then_some(()) else {
        return Err("qqbot inbound payload must contain text or attachments".to_string());
    };

    Ok(ValidatedQqbotInbound {
        inbound,
        text: req.text.to_string(),
        local_node_id: local_node_id.to_string(),
    })
}

fn to_slash_command(kind: QqSlashCommandKind) -> QqbotSlashCommand {
    mux::mux2(
        cmp::eq(kind, QqSlashCommandKind::ListTargets),
        QqbotSlashCommand::ListTargets,
        mux::mux2(
            cmp::eq(kind, QqSlashCommandKind::Status),
            QqbotSlashCommand::Status,
            QqbotSlashCommand::Help,
        ),
    )
}

fn assemble_local_qqbot_prompt<'a>(
    sender_header: &str,
    body: &str,
    ctx: &S9QqbotInboundContext<'a>,
    quoted_preview_max_chars: usize,
) -> Result<String, String> {
    let mut lines = vec![format!(
        "[QQBot 用户来信 · 等价用户输入通道 · 哪里入哪里出：必须使用 qqbot.send 原路回复，正文第一行必须写 {sender_header}]"
    )];
    ctx.is_quote_reply
        .then(|| ctx.quoted_text)
        .flatten()
        .map(str::trim)
        .filter(|qt| !qt.is_empty())
        .map(|qt| {
            lines.push(format!(
                "（引用消息：{}）",
                qt.chars().take(quoted_preview_max_chars).collect::<String>()
            ));
        });
    (!body.is_empty())
        .then(|| lines.push(body.to_string()))
        .unwrap_or(());
    for att in ctx.attachments.iter().filter(|att| !att.path.is_empty()) {
        lines.push(format!("附件路径：{}", att.path));
    }
    let serialized = logic::not(ctx.failed_attachments.is_empty())
        .then(|| {
            serde_json::to_string(ctx.failed_attachments)
                .map_err(|e| format!("failed to serialize failedAttachments: {e}"))
        })
        .transpose()?;
    serialized.map(|serialized| lines.push(format!("部分附件下载失败：{serialized}")));
    Ok(lines.join("\n"))
}

fn qq_resolved_route_kind(route: &QqResolvedRoute) -> QqbotResolvedRouteKind {
    let QqResolvedRoute::LocalAgent { .. } = route else {
        let QqResolvedRoute::RemoteProject { .. } = route else {
            return QqbotResolvedRouteKind::NotFound;
        };
        return QqbotResolvedRouteKind::RemoteProject;
    };
    QqbotResolvedRouteKind::LocalAgent
}

/// Step 2 (`s9_qqbot_inbound`): resolves slash commands via `parse_qq_slash_command`, target
/// addresses via `resolve_qqbot_route_pure`, and adjudicates dispatch via `QQBOT_INBOUND_DISPATCH_RULE_TABLE`.
fn resolve_qqbot_inbound_route<'a>(
    ctx: &S9QqbotInboundContext<'a>,
    validated: ValidatedQqbotInbound,
) -> Result<AdmittedQqbotInbound, String> {
    let policy = ctx.policy;
    let slash_kind = parse_qq_slash_command(&validated.text);
    let resolved_route = mux::mux2_lazy(
        slash_kind.is_none(),
        (),
        |_| {
            Some(resolve_qqbot_route_pure(
                &validated.text,
                ctx.quoted_address,
                &validated.local_node_id,
                ctx.workspaces,
                ctx.peer_ids,
            ))
        },
        |_| None,
    );

    let route_kind = resolved_route.as_ref().map(qq_resolved_route_kind);

    let has_slash = slash_kind.is_some();
    let rule = appsdk_table_engine::find_rule(policy.dispatch_rules, |r| {
        r.has_slash_command == has_slash && r.route_kind.is_none_or(|k| Some(k) == route_kind)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "QQBOT_INBOUND_DISPATCH_RULE_TABLE missing rule".to_string())?;

    let route = 'route: {
        let QqbotInboundDisposition::SlashCommand = rule.disposition else {
            let QqbotInboundDisposition::RemoteNodeForward = rule.disposition else {
                let QqbotInboundDisposition::LocalChatDeliver = rule.disposition else {
                    let Some(QqResolvedRoute::NotFound { requested }) = resolved_route else {
                        return Err("missing NotFound route resolution".to_string());
                    };
                    let reply_text = format!(
                        "[CEO] 未找到投递目标「{requested}」，请发送 /list 查看所有可用目标（支持 [project] 与 [machine.project]）。"
                    );
                    break 'route QqbotDispatchRoute::RejectInvalid {
                        requested,
                        reply_text,
                    };
                };
                let Some(QqResolvedRoute::LocalAgent {
                    agent_key,
                    sender_header,
                    body,
                }) = resolved_route
                else {
                    return Err("missing LocalAgent route resolution".to_string());
                };
                let assembled_prompt = assemble_local_qqbot_prompt(
                    &sender_header,
                    &body,
                    ctx,
                    policy.quoted_preview_max_chars,
                )?;
                break 'route QqbotDispatchRoute::LocalChatDeliver {
                    agent_key,
                    sender_header,
                    body,
                    assembled_prompt,
                };
            };
            let Some(QqResolvedRoute::RemoteProject {
                machine_id,
                project_address,
                sender_header,
                body,
            }) = resolved_route
            else {
                return Err("missing RemoteProject route resolution".to_string());
            };
            let forwarded_text = format!("[{project_address}] {body}");
            break 'route QqbotDispatchRoute::RemoteNodeForward {
                machine_id,
                project_address,
                sender_header,
                body,
                forwarded_text,
            };
        };
        let kind = slash_kind.ok_or_else(|| "missing slash command kind".to_string())?;
        break 'route QqbotDispatchRoute::SlashCommand {
            command: to_slash_command(kind),
            raw_text: validated.text.trim().to_string(),
        };
    };

    Ok(AdmittedQqbotInbound {
        inbound: validated.inbound,
        route,
    })
}

/// Single authoritative S9 QQ Bot inbound dispatch chip.
#[compile_chips(typed)]
pub fn s9_qqbot_inbound<'a>(
) -> impl CompositeChip<S9QqbotInboundContext<'a>, QqbotInboundRequest<'a>, AdmittedQqbotInbound> {
    StaticChain::bind_chips(
        "S9QqbotInbound",
        "qqbot_inbound_request",
        "admitted_qqbot_inbound",
        [
            Chip::new(
                "ValidateQqbotInboundPayload",
                "qqbot_inbound_request",
                "validated_qqbot_inbound",
                Effect::Pure,
                validate_qqbot_inbound_payload,
            ),
            Chip::new(
                "ResolveQqbotInboundRoute",
                "validated_qqbot_inbound",
                "admitted_qqbot_inbound",
                Effect::Pure,
                resolve_qqbot_inbound_route,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S9ClusterRouteChip: ValidateClusterTarget -> AdjudicateClusterDispatch
// ---------------------------------------------------------------------------

/// Raw request entering `S9_CLUSTER_ROUTE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterRouteRequest {
    pub local_node_id: String,
    pub target_node_id: String,
    pub topic: String,
    pub endpoint_url: Option<String>,
    pub peer_known: bool,
    pub peer_online: bool,
    pub require_known_peer: bool,
    pub durable_outbox_on_offline: bool,
}

/// Port emitted after validating node identities, anti-self-routing, and endpoint URL syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedClusterTarget {
    pub route: ClusterRouteRef,
    pub endpoint_url: Option<String>,
    pub peer_known: bool,
    pub peer_online: bool,
    pub durable_outbox_on_offline: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterTopicEndpointRule {
    pub topic: Option<&'static str>,
    pub http_path: Option<&'static str>,
    pub zterm_delivery_mode: &'static str,
}

// @table:protocols module=s9_edge_channels object=ClusterTopicEndpoint
pub const CLUSTER_TOPIC_ENDPOINT_TABLE: &[ClusterTopicEndpointRule] = &[
    ClusterTopicEndpointRule {
        topic: Some("qqbot.inbound"),
        http_path: Some("/api/qqbot/inbound"),
        zterm_delivery_mode: "durable_queue",
    },
    ClusterTopicEndpointRule {
        topic: Some("qqbot.send"),
        http_path: Some("/api/op/qqbot/global"),
        zterm_delivery_mode: "durable_queue",
    },
    ClusterTopicEndpointRule {
        topic: Some("ha.infra.sync.v1"),
        http_path: Some("/api/cluster/envelope"),
        zterm_delivery_mode: "best_effort",
    },
    ClusterTopicEndpointRule {
        topic: Some("provider.error"),
        http_path: Some("/api/cluster/provider-error"),
        zterm_delivery_mode: "durable_queue",
    },
    ClusterTopicEndpointRule {
        topic: Some("ha.ticket.dispatch.v1"),
        http_path: None,
        zterm_delivery_mode: "reliable",
    },
    ClusterTopicEndpointRule {
        topic: Some("ha.ticket.report.v1"),
        http_path: None,
        zterm_delivery_mode: "reliable",
    },
    ClusterTopicEndpointRule {
        topic: None,
        http_path: None,
        zterm_delivery_mode: "durable_queue",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClusterRouteDisposition {
    DirectHttpWithZtermFallback,
    ZtermRelay,
    DurableOutboxQueue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterDispatchRule {
    pub has_http_url: bool,
    pub peer_online: Option<bool>,
    pub durable_outbox_on_offline: Option<bool>,
    pub disposition: ClusterRouteDisposition,
}

// @table:decisions module=s9_edge_channels object=ClusterDispatchRoute
pub const CLUSTER_DISPATCH_ROUTE_TABLE: &[ClusterDispatchRule] = &[
    ClusterDispatchRule {
        has_http_url: true,
        peer_online: None,
        durable_outbox_on_offline: None,
        disposition: ClusterRouteDisposition::DirectHttpWithZtermFallback,
    },
    ClusterDispatchRule {
        has_http_url: false,
        peer_online: Some(false),
        durable_outbox_on_offline: Some(true),
        disposition: ClusterRouteDisposition::DurableOutboxQueue,
    },
    ClusterDispatchRule {
        has_http_url: false,
        peer_online: Some(false),
        durable_outbox_on_offline: Some(false),
        disposition: ClusterRouteDisposition::ZtermRelay,
    },
    ClusterDispatchRule {
        has_http_url: false,
        peer_online: Some(true),
        durable_outbox_on_offline: None,
        disposition: ClusterRouteDisposition::ZtermRelay,
    },
];

/// Cold policy table injected into `s9_cluster_route` via `&S9ClusterRoutePolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S9ClusterRoutePolicyTable {
    pub allowed_http_schemes: &'static [&'static str],
    pub forbid_self_routing: bool,
    pub topic_endpoints: &'static [ClusterTopicEndpointRule],
    pub dispatch_rules: &'static [ClusterDispatchRule],
}

pub const DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE: S9ClusterRoutePolicyTable =
    S9ClusterRoutePolicyTable {
        allowed_http_schemes: &["http://", "https://"],
        forbid_self_routing: true,
        topic_endpoints: CLUSTER_TOPIC_ENDPOINT_TABLE,
        dispatch_rules: CLUSTER_DISPATCH_ROUTE_TABLE,
    };

/// Step 1 (`s9_cluster_route`): validates `ClusterRouteRef`, rejects self-routing,
/// normalizes & validates `endpoint_url`, and checks `require_known_peer`.
fn validate_cluster_target(
    policy: &S9ClusterRoutePolicyTable,
    req: ClusterRouteRequest,
) -> Result<ValidatedClusterTarget, String> {
    let route = ClusterRouteRef::new(&req.local_node_id, &req.target_node_id, &req.topic)?;
    let self_routing = logic::and(
        policy.forbid_self_routing,
        route
            .target_node_id()
            .eq_ignore_ascii_case(route.local_node_id()),
    );
    let Some(()) = logic::not(self_routing).then_some(()) else {
        return Err(format!(
            "cannot route cluster dispatch `{}` to local node `{}`",
            route.topic(),
            route.local_node_id()
        ));
    };

    let endpoint_candidate = req
        .endpoint_url
        .as_deref()
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty());
    let endpoint_invalid = endpoint_candidate.is_some_and(|url| {
        !policy
            .allowed_http_schemes
            .iter()
            .any(|scheme| url.starts_with(scheme))
    });
    let Some(()) = logic::not(endpoint_invalid).then_some(()) else {
        let url = endpoint_candidate.expect("endpoint invalid checked");
        return Err(format!(
            "cluster peer endpointUrl must start with http:// or https://: {url}"
        ));
    };
    let endpoint_url = endpoint_candidate.map(ToString::to_string);

    let unknown_target = logic::and3(
        req.require_known_peer,
        logic::not(req.peer_known),
        endpoint_url.is_none(),
    );
    let Some(()) = logic::not(unknown_target).then_some(()) else {
        return Err(format!(
            "unknown cluster target node `{}`",
            route.target_node_id()
        ));
    };

    Ok(ValidatedClusterTarget {
        route,
        endpoint_url,
        peer_known: req.peer_known,
        peer_online: req.peer_online,
        durable_outbox_on_offline: req.durable_outbox_on_offline,
    })
}

/// Step 2 (`s9_cluster_route`): resolves topic HTTP path and delivery mode via
/// `CLUSTER_TOPIC_ENDPOINT_TABLE` and adjudicates transport via `CLUSTER_DISPATCH_ROUTE_TABLE`.
fn adjudicate_cluster_dispatch(
    policy: &S9ClusterRoutePolicyTable,
    validated: ValidatedClusterTarget,
) -> Result<AdmittedClusterRoute, String> {
    let topic = validated.route.topic();
    let exact_topic_spec =
        appsdk_table_engine::find_rule(policy.topic_endpoints, |r| r.topic == Some(topic))
            .map_err(str::to_string)?;
    let topic_spec = 'topic: {
        let Some(spec) = exact_topic_spec else {
            break 'topic appsdk_table_engine::find_rule(policy.topic_endpoints, |r| {
                r.topic.is_none()
            })
            .map_err(str::to_string)?
            .ok_or_else(|| "CLUSTER_TOPIC_ENDPOINT_TABLE missing rule".to_string())?;
        };
        break 'topic spec;
    };

    let http_url = validated
        .endpoint_url
        .as_ref()
        .zip(topic_spec.http_path)
        .map(|(base, path)| format!("{base}{path}"));
    let has_http_url = http_url.is_some();
    let m_opt = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);

    let route_rule = appsdk_table_engine::find_rule(policy.dispatch_rules, |r| {
        r.has_http_url == has_http_url
            && m_opt(r.peer_online, validated.peer_online)
            && m_opt(r.durable_outbox_on_offline, validated.durable_outbox_on_offline)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "CLUSTER_DISPATCH_ROUTE_TABLE missing rule".to_string())?;

    let transport = 'transport: {
        let ClusterRouteDisposition::DirectHttpWithZtermFallback = route_rule.disposition else {
            let ClusterRouteDisposition::ZtermRelay = route_rule.disposition else {
                break 'transport ClusterTransportPlan::DurableOutboxQueue;
            };
            break 'transport ClusterTransportPlan::ZtermRelay {
                delivery_mode: topic_spec.zterm_delivery_mode,
            };
        };
        let url = http_url
            .clone()
            .ok_or_else(|| "missing http_url for DirectHttpWithZtermFallback".to_string())?;
        break 'transport ClusterTransportPlan::DirectHttpWithZtermFallback {
            http_url: url,
            zterm_delivery_mode: topic_spec.zterm_delivery_mode,
        };
    };

    Ok(AdmittedClusterRoute {
        route: validated.route,
        http_url,
        transport,
        peer_known: validated.peer_known,
        peer_online: validated.peer_online,
    })
}

/// Single authoritative S9 cluster node routing chip.
#[compile_chips(typed)]
pub fn s9_cluster_route(
) -> impl CompositeChip<S9ClusterRoutePolicyTable, ClusterRouteRequest, AdmittedClusterRoute> {
    StaticChain::bind_chips(
        "S9ClusterRoute",
        "cluster_route_request",
        "admitted_cluster_route",
        [
            Chip::new(
                "ValidateClusterTarget",
                "cluster_route_request",
                "validated_cluster_target",
                Effect::Pure,
                validate_cluster_target,
            ),
            Chip::new(
                "AdjudicateClusterDispatch",
                "validated_cluster_target",
                "admitted_cluster_route",
                Effect::Pure,
                adjudicate_cluster_dispatch,
            ),
        ],
    )
}


// ---------------------------------------------------------------------------
// 3. S9BrowserOpPlanChip: NormalizeBrowserOpRequest -> ResolveBrowserBackend
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserSessionBackend {
    EgoBrowser,
    ChromeCdp,
}

impl BrowserSessionBackend {
    pub fn as_str(self) -> &'static str {
        mux::mux2(
            cmp::eq(self, BrowserSessionBackend::EgoBrowser),
            "ego-browser",
            "chrome-cdp",
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserOpPlanRequest {
    pub cdp_port: Option<u16>,
    pub ego_browser_available: bool,
    pub session_exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedBrowserOpRequest {
    pub normalized_cdp_port: Option<u16>,
    pub ego_browser_available: bool,
    pub session_exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserOpPlan {
    pub normalized_cdp_port: Option<u16>,
    pub backend: BrowserSessionBackend,
    pub was_new_session: bool,
    pub uses_ego_browser: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserOpBackendRule {
    pub has_valid_cdp_port: bool,
    pub ego_browser_available: bool,
    pub backend: BrowserSessionBackend,
}

// @table:decisions object=BrowserOpBackendPolicy module=s9_edge_channels
pub const S9_BROWSER_OP_BACKEND_RULE_TABLE: &[BrowserOpBackendRule] = &[
    BrowserOpBackendRule {
        has_valid_cdp_port: true,
        ego_browser_available: false,
        backend: BrowserSessionBackend::ChromeCdp,
    },
    BrowserOpBackendRule {
        has_valid_cdp_port: true,
        ego_browser_available: true,
        backend: BrowserSessionBackend::ChromeCdp,
    },
    BrowserOpBackendRule {
        has_valid_cdp_port: false,
        ego_browser_available: true,
        backend: BrowserSessionBackend::EgoBrowser,
    },
    BrowserOpBackendRule {
        has_valid_cdp_port: false,
        ego_browser_available: false,
        backend: BrowserSessionBackend::ChromeCdp,
    },
];

#[derive(Debug, Clone, Copy)]
pub struct S9BrowserOpPolicyTable {
    pub backend_rules: &'static [BrowserOpBackendRule],
}

pub const DEFAULT_S9_BROWSER_OP_POLICY_TABLE: S9BrowserOpPolicyTable = S9BrowserOpPolicyTable {
    backend_rules: S9_BROWSER_OP_BACKEND_RULE_TABLE,
};

fn normalize_browser_op_request(_policy: &S9BrowserOpPolicyTable, req: BrowserOpPlanRequest) -> Result<ValidatedBrowserOpRequest, String> {
    Ok(ValidatedBrowserOpRequest {
        normalized_cdp_port: req.cdp_port.filter(|&port| port > 0),
        ego_browser_available: req.ego_browser_available,
        session_exists: req.session_exists,
    })
}

fn resolve_browser_backend(
    policy: &S9BrowserOpPolicyTable,
    validated: ValidatedBrowserOpRequest,
) -> Result<BrowserOpPlan, String> {
    let has_valid_cdp_port = validated.normalized_cdp_port.is_some();
    let rule = appsdk_table_engine::find_rule(policy.backend_rules, |rule| {
        rule.has_valid_cdp_port == has_valid_cdp_port
            && rule.ego_browser_available == validated.ego_browser_available
    })?
    .ok_or("S9_BROWSER_OP_BACKEND_RULE_TABLE must be total")?;
    Ok(BrowserOpPlan {
        normalized_cdp_port: validated.normalized_cdp_port,
        backend: rule.backend,
        was_new_session: !validated.session_exists,
        uses_ego_browser: rule.backend == BrowserSessionBackend::EgoBrowser,
    })
}

/** Compile-time wired S9 browser operation planning chip. */
#[compile_chips(typed)]
pub fn s9_browser_op_plan(
) -> impl CompositeChip<S9BrowserOpPolicyTable, BrowserOpPlanRequest, BrowserOpPlan> {
    StaticChain::bind_chips(
        "S9BrowserOpPlan",
        "browser_op_plan_request",
        "browser_op_plan",
        [
            Chip::new(
                "NormalizeBrowserOpRequest",
                "browser_op_plan_request",
                "validated_browser_op_request",
                Effect::Pure,
                normalize_browser_op_request,
            ),
            Chip::new(
                "ResolveBrowserBackend",
                "validated_browser_op_request",
                "browser_op_plan",
                Effect::Pure,
                resolve_browser_backend,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 4. S9BrowserTakeoverPlanChip: ValidateTakeoverIntent -> PlanTakeoverTransition
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserTakeoverPlanAction {
    RequestTakeover,
    ReleaseToAgent,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserControlPlanMode {
    AgentActive,
    HumanControl,
    TakeoverPending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserTakeoverPlanRequest {
    pub action: BrowserTakeoverPlanAction,
    pub in_flight_op: bool,
    pub current_mode: BrowserControlPlanMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedBrowserTakeover {
    pub action: BrowserTakeoverPlanAction,
    pub in_flight_op: bool,
    pub current_mode: BrowserControlPlanMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserTakeoverPlan {
    pub next_mode: BrowserControlPlanMode,
    pub requires_fresh_snapshot: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserTakeoverRule {
    pub action: BrowserTakeoverPlanAction,
    pub in_flight_op: bool,
    pub next_mode: BrowserControlPlanMode,
    pub requires_fresh_snapshot: bool,
}

// @table:decisions object=BrowserTakeoverPolicy module=s9_edge_channels
pub const S9_BROWSER_TAKEOVER_RULE_TABLE: &[BrowserTakeoverRule] = &[
    BrowserTakeoverRule { action: BrowserTakeoverPlanAction::RequestTakeover, in_flight_op: true, next_mode: BrowserControlPlanMode::TakeoverPending, requires_fresh_snapshot: false },
    BrowserTakeoverRule { action: BrowserTakeoverPlanAction::RequestTakeover, in_flight_op: false, next_mode: BrowserControlPlanMode::HumanControl, requires_fresh_snapshot: false },
    BrowserTakeoverRule { action: BrowserTakeoverPlanAction::ReleaseToAgent, in_flight_op: false, next_mode: BrowserControlPlanMode::AgentActive, requires_fresh_snapshot: true },
    BrowserTakeoverRule { action: BrowserTakeoverPlanAction::ReleaseToAgent, in_flight_op: true, next_mode: BrowserControlPlanMode::AgentActive, requires_fresh_snapshot: true },
    BrowserTakeoverRule { action: BrowserTakeoverPlanAction::Cancel, in_flight_op: false, next_mode: BrowserControlPlanMode::AgentActive, requires_fresh_snapshot: true },
    BrowserTakeoverRule { action: BrowserTakeoverPlanAction::Cancel, in_flight_op: true, next_mode: BrowserControlPlanMode::AgentActive, requires_fresh_snapshot: true },
];

#[derive(Debug, Clone, Copy)]
pub struct S9BrowserTakeoverPolicyTable {
    pub takeover_rules: &'static [BrowserTakeoverRule],
}

pub const DEFAULT_S9_BROWSER_TAKEOVER_POLICY_TABLE: S9BrowserTakeoverPolicyTable =
    S9BrowserTakeoverPolicyTable { takeover_rules: S9_BROWSER_TAKEOVER_RULE_TABLE };

fn validate_browser_takeover_intent(
    _policy: &S9BrowserTakeoverPolicyTable,
    req: BrowserTakeoverPlanRequest,
) -> Result<ValidatedBrowserTakeover, String> {
    Ok(ValidatedBrowserTakeover {
        action: req.action,
        in_flight_op: req.in_flight_op,
        current_mode: req.current_mode,
    })
}

fn plan_browser_takeover_transition(
    policy: &S9BrowserTakeoverPolicyTable,
    validated: ValidatedBrowserTakeover,
) -> Result<BrowserTakeoverPlan, String> {
    let rule = appsdk_table_engine::find_rule(policy.takeover_rules, |rule| {
        rule.action == validated.action && rule.in_flight_op == validated.in_flight_op
    })?
    .ok_or("S9_BROWSER_TAKEOVER_RULE_TABLE must be total")?;
    Ok(BrowserTakeoverPlan {
        next_mode: rule.next_mode,
        requires_fresh_snapshot: rule.requires_fresh_snapshot,
    })
}

/** Compile-time wired S9 browser takeover planning chip. */
#[compile_chips(typed)]
pub fn s9_browser_takeover_plan(
) -> impl CompositeChip<S9BrowserTakeoverPolicyTable, BrowserTakeoverPlanRequest, BrowserTakeoverPlan>
{
    StaticChain::bind_chips(
        "S9BrowserTakeoverPlan",
        "browser_takeover_plan_request",
        "browser_takeover_plan",
        [
            Chip::new(
                "ValidateBrowserTakeoverIntent",
                "browser_takeover_plan_request",
                "validated_browser_takeover",
                Effect::Pure,
                validate_browser_takeover_intent,
            ),
            Chip::new(
                "PlanBrowserTakeoverTransition",
                "validated_browser_takeover",
                "browser_takeover_plan",
                Effect::Pure,
                plan_browser_takeover_transition,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pipeline_runtime::ontology::CompositeChip;
    use ha_types::{agent_key_for_project, ConsoleAgentRole, DEFAULT_CEO_AGENT_KEY};

    fn sample_workspaces() -> Vec<QqWorkspaceRouteView> {
        vec![
            QqWorkspaceRouteView {
                workspace_name: "humanagent".into(),
                machine_id: None,
                projects: vec![("proj-ha".into(), "humanagent".into())],
            },
            QqWorkspaceRouteView {
                workspace_name: "net-patrol".into(),
                machine_id: Some("homewrt".into()),
                projects: vec![("proj-np".into(), "net-patrol".into())],
            },
        ]
    }

    fn base_qq_req<'a>(text: &'a str) -> QqbotInboundRequest<'a> {
        QqbotInboundRequest {
            channel: "qqbot",
            batch_id: Some("batch-1"),
            sender_id: "qq-user-01",
            text,
        }
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s9_chips() {
        let inbound_insp = s9_qqbot_inbound().inspect();
        assert_eq!(
            inbound_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateQqbotInboundPayload", "ResolveQqbotInboundRoute"]
        );
        pipeline_runtime::graph_topology(&inbound_insp.graph).unwrap();
        assert_eq!(inbound_insp.graph.id, "S9QqbotInbound");

        let cluster_insp = s9_cluster_route().inspect();
        assert_eq!(
            cluster_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateClusterTarget", "AdjudicateClusterDispatch"]
        );
        pipeline_runtime::graph_topology(&cluster_insp.graph).unwrap();
        assert_eq!(cluster_insp.graph.id, "S9ClusterRoute");
    }

    #[test]
    fn s9_tables_cover_all_decision_combinations() {
        for has_slash in [false, true] {
            let candidates = if has_slash {
                vec![None]
            } else {
                vec![
                    Some(QqbotResolvedRouteKind::LocalAgent),
                    Some(QqbotResolvedRouteKind::RemoteProject),
                    Some(QqbotResolvedRouteKind::NotFound),
                ]
            };
            for route_kind in candidates {
                let matched = appsdk_table_engine::find_rule(QQBOT_INBOUND_DISPATCH_RULE_TABLE, |r| {
                    r.has_slash_command == has_slash
                        && r.route_kind.is_none_or(|k| Some(k) == route_kind)
                })
                .unwrap();
                assert!(matched.is_some(), "missing rule for ({has_slash}, {route_kind:?})");
            }
        }

        let m_opt = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
        for has_http in [false, true] {
            for online in [false, true] {
                for outbox in [false, true] {
                    let matched = appsdk_table_engine::find_rule(CLUSTER_DISPATCH_ROUTE_TABLE, |r| {
                        r.has_http_url == has_http
                            && m_opt(r.peer_online, online)
                            && m_opt(r.durable_outbox_on_offline, outbox)
                    })
                    .unwrap();
                    assert!(
                        matched.is_some(),
                        "missing cluster dispatch rule for ({has_http}, {online}, {outbox})"
                    );
                }
            }
        }
    }

    #[test]
    fn s9_qqbot_inbound_routes_slash_remote_local_and_rejects_invalid() {
        let ws = sample_workspaces();
        let peers = vec!["homewrt".to_string()];
        let base_ctx = S9QqbotInboundContext {
            policy: &DEFAULT_S9_QQBOT_INBOUND_POLICY_TABLE,
            local_node_id: "mac-studio",
            workspaces: &ws,
            peer_ids: &peers,
            attachments: &[],
            failed_attachments: &[],
            is_quote_reply: false,
            quoted_address: None,
            quoted_text: None,
        };

        // 1. Slash command
        let slash = s9_qqbot_inbound().run(&base_ctx, base_qq_req("/ls")).unwrap();
        assert_eq!(
            slash.route,
            QqbotDispatchRoute::SlashCommand {
                command: QqbotSlashCommand::ListTargets,
                raw_text: "/ls".into(),
            }
        );

        // 2. Remote node forward
        let remote = s9_qqbot_inbound()
            .run(&base_ctx, base_qq_req("[homewrt.net-patrol] check link"))
            .unwrap();
        assert_eq!(
            remote.route,
            QqbotDispatchRoute::RemoteNodeForward {
                machine_id: "homewrt".into(),
                project_address: "net-patrol".into(),
                sender_header: "[homewrt.net-patrol]".into(),
                body: "check link".into(),
                forwarded_text: "[net-patrol] check link".into(),
            }
        );

        // 3. Local chat deliver (project + quote reply + attachment path)
        let local_atts = vec![QqbotInboundAttachmentMeta {
            path: "/tmp/qq/snap.png".into(),
            filename: "snap.png".into(),
            content_type: "image/png".into(),
            size: 1024,
        }];
        let local_failed = vec![QqbotFailedAttachment {
            ok: false,
            filename: "bad.png".into(),
            content_type: "image/png".into(),
            error: "HTTP_404".into(),
        }];
        let local_ctx = S9QqbotInboundContext {
            attachments: &local_atts,
            failed_attachments: &local_failed,
            is_quote_reply: true,
            quoted_address: Some("humanagent"),
            quoted_text: Some("[humanagent] previous report"),
            ..base_ctx.clone()
        };
        let local = s9_qqbot_inbound().run(&local_ctx, base_qq_req("continue")).unwrap();
        match local.route {
            QqbotDispatchRoute::LocalChatDeliver {
                agent_key,
                sender_header,
                body,
                assembled_prompt,
            } => {
                assert_eq!(
                    agent_key,
                    agent_key_for_project("proj-ha", ConsoleAgentRole::Explicit)
                );
                assert_eq!(sender_header, "[humanagent]");
                assert_eq!(body, "continue");
                assert!(assembled_prompt.contains("[QQBot 用户来信"));
                assert!(assembled_prompt.contains("必须写 [humanagent]"));
                assert!(assembled_prompt.contains("（引用消息：[humanagent] previous report）"));
                assert!(assembled_prompt.contains("附件路径：/tmp/qq/snap.png"));
                assert!(assembled_prompt.contains(
                    r#"部分附件下载失败：[{"ok":false,"filename":"bad.png","contentType":"image/png","error":"HTTP_404"}]"#
                ));
            }
            other => panic!("expected LocalChatDeliver, got {other:?}"),
        }

        // 4. Default CEO when no bracket/quote
        let ceo = s9_qqbot_inbound().run(&base_ctx, base_qq_req("hello ceo")).unwrap();
        match ceo.route {
            QqbotDispatchRoute::LocalChatDeliver { agent_key, .. } => {
                assert_eq!(agent_key, DEFAULT_CEO_AGENT_KEY);
            }
            other => panic!("expected LocalChatDeliver for CEO, got {other:?}"),
        }

        // 5. RejectInvalid for unknown explicit target
        let not_found = s9_qqbot_inbound()
            .run(&base_ctx, base_qq_req("[unknown.proj] hello"))
            .unwrap();
        assert!(matches!(
            not_found.route,
            QqbotDispatchRoute::RejectInvalid { ref requested, .. } if requested == "unknown.proj"
        ));

        // 6. Invalid boundary payloads fail closed before ResolveQqbotInboundRoute
        let empty_payload = base_qq_req("   ");
        assert!(s9_qqbot_inbound().run(&base_ctx, empty_payload).is_err());

        let mut blank_sender = base_qq_req("hello");
        blank_sender.sender_id = "  ";
        assert!(s9_qqbot_inbound().run(&base_ctx, blank_sender).is_err());
    }

    #[test]
    fn s9_cluster_route_adjudicates_http_zterm_outbox_and_rejects_invalid() {
        // 1. Known peer with HTTP endpoint -> DirectHttpWithZtermFallback
        let http_route = s9_cluster_route()
            .run(
                &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
                ClusterRouteRequest {
                    local_node_id: "mac-studio".into(),
                    target_node_id: "homewrt".into(),
                    topic: "qqbot.inbound".into(),
                    endpoint_url: Some("https://100.64.0.2:18790/".into()),
                    peer_known: true,
                    peer_online: true,
                    require_known_peer: true,
                    durable_outbox_on_offline: false,
                },
            )
            .unwrap();
        assert_eq!(
            http_route.http_url.as_deref(),
            Some("https://100.64.0.2:18790/api/qqbot/inbound")
        );
        assert_eq!(
            http_route.transport,
            ClusterTransportPlan::DirectHttpWithZtermFallback {
                http_url: "https://100.64.0.2:18790/api/qqbot/inbound".into(),
                zterm_delivery_mode: "durable_queue",
            }
        );

        // 2. Topic without HTTP endpoint -> ZtermRelay with reliable delivery
        let ticket_route = s9_cluster_route()
            .run(
                &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
                ClusterRouteRequest {
                    local_node_id: "mac-studio".into(),
                    target_node_id: "homewrt".into(),
                    topic: "ha.ticket.dispatch.v1".into(),
                    endpoint_url: Some("https://100.64.0.2:18790".into()),
                    peer_known: true,
                    peer_online: true,
                    require_known_peer: true,
                    durable_outbox_on_offline: false,
                },
            )
            .unwrap();
        assert_eq!(ticket_route.http_url, None);
        assert_eq!(
            ticket_route.transport,
            ClusterTransportPlan::ZtermRelay {
                delivery_mode: "reliable",
            }
        );

        // 3. Offline peer without endpoint + durable_outbox_on_offline -> DurableOutboxQueue
        let outbox_route = s9_cluster_route()
            .run(
                &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
                ClusterRouteRequest {
                    local_node_id: "mac-studio".into(),
                    target_node_id: "homewrt".into(),
                    topic: "ha.ticket.dispatch.v1".into(),
                    endpoint_url: None,
                    peer_known: true,
                    peer_online: false,
                    require_known_peer: false,
                    durable_outbox_on_offline: true,
                },
            )
            .unwrap();
        assert_eq!(outbox_route.transport, ClusterTransportPlan::DurableOutboxQueue);

        // 4. Self-routing rejected
        let self_err = s9_cluster_route()
            .run(
                &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
                ClusterRouteRequest {
                    local_node_id: "mac-studio".into(),
                    target_node_id: "MAC-STUDIO".into(),
                    topic: "qqbot.inbound".into(),
                    endpoint_url: None,
                    peer_known: true,
                    peer_online: true,
                    require_known_peer: false,
                    durable_outbox_on_offline: false,
                },
            )
            .unwrap_err();
        assert!(self_err.contains("local node"), "{self_err}");

        // 5. Invalid endpoint URL rejected
        let bad_url = s9_cluster_route()
            .run(
                &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
                ClusterRouteRequest {
                    local_node_id: "mac-studio".into(),
                    target_node_id: "homewrt".into(),
                    topic: "qqbot.inbound".into(),
                    endpoint_url: Some("ftp://bad-host".into()),
                    peer_known: true,
                    peer_online: true,
                    require_known_peer: false,
                    durable_outbox_on_offline: false,
                },
            )
            .unwrap_err();
        assert!(bad_url.contains("http:// or https://"), "{bad_url}");

        // 6. Unknown peer rejected when require_known_peer = true
        let unknown = s9_cluster_route()
            .run(
                &DEFAULT_S9_CLUSTER_ROUTE_POLICY_TABLE,
                ClusterRouteRequest {
                    local_node_id: "mac-studio".into(),
                    target_node_id: "ghost-node".into(),
                    topic: "qqbot.inbound".into(),
                    endpoint_url: None,
                    peer_known: false,
                    peer_online: false,
                    require_known_peer: true,
                    durable_outbox_on_offline: false,
                },
            )
            .unwrap_err();
        assert!(unknown.contains("unknown cluster target node"), "{unknown}");
    }
}
