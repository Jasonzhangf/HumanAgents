//! Multi-path connection route owner (`~/.humanagent/connection-routes.json`).
//!
//! Coordinates automated ZTerm-style routing (`UDP P2P hole-punch -> Tailscale -> Relay -> LAN`),
//! manual global/per-node overrides, fast direct connect failover, health tracking with
//! cooldown backoff, and periodic background upgrade probing.

use super::lease::now_epoch_ms;
use super::udp_punch::{detect_local_lan_ip, detect_local_tailscale_ip, UdpPunchManager};
use crate::KernelRuntime;
use ha_operators::fsm::{
    apply_route_health_event, classify_host_route_kind, evaluate_route_upgrade_policy,
    normalize_route_priority, plan_node_routes, ConnectionRoutePolicyConfig, NodeRouteOverride,
    NodeRoutePlan, PeerRouteCandidate, RouteHealthOp, RouteHealthRecord, RouteSelectionMode,
    RouteUpgradeDecision, TransportRouteKind, DEFAULT_DIRECT_CONNECT_TIMEOUT_MS,
    DEFAULT_PROBE_INTERVAL_SECS, DEFAULT_ROUTE_PRIORITY_TABLE,
};
use ha_operators::zterm_bridge_op::ZTermHttpTunnelRequest;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use pipeline_runtime::operators::parse_gate;

const POLICY_FILENAME: &str = "connection-routes.json";

#[derive(Debug, Clone)]
pub struct RoutedHttpResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub transport: TransportRouteKind,
    pub mode: RouteSelectionMode,
    pub rtt_ms: u64,
    pub attempted: Vec<String>,
}

pub struct ConnectionRouteRuntime {
    policy_path: PathBuf,
    policy: RwLock<ConnectionRoutePolicyConfig>,
    health: RwLock<HashMap<(String, TransportRouteKind), RouteHealthRecord>>,
    fast_http_client: reqwest::Client,
    pub udp_punch: Arc<UdpPunchManager>,
}

impl ConnectionRouteRuntime {
    pub fn load(data_root: &Path) -> Self {
        let policy_path = data_root.join(POLICY_FILENAME);
        let mut policy = ha_store::read_json_document::<ConnectionRoutePolicyConfig>(&policy_path)
            .ok()
            .flatten()
            .unwrap_or_default();
        // Migrate the legacy built-in priority order to the new ZTerm-aligned default.
        let legacy_default = vec![
            TransportRouteKind::Lan,
            TransportRouteKind::Tailscale,
            TransportRouteKind::UdpPunch,
            TransportRouteKind::Relay,
        ];
        if policy.default_priority == legacy_default {
            policy.default_priority = DEFAULT_ROUTE_PRIORITY_TABLE.to_vec();
        }
        let timeout_ms = policy
            .direct_connect_timeout_ms
            .clamp(300, 15_000);
        let fast_http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(timeout_ms))
            .timeout(Duration::from_secs(20))
            .tcp_nodelay(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            policy_path,
            policy: RwLock::new(policy),
            health: RwLock::new(HashMap::new()),
            fast_http_client,
            udp_punch: Arc::new(UdpPunchManager::new()),
        }
    }

    pub fn policy_snapshot(&self) -> ConnectionRoutePolicyConfig {
        self.policy.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn save_policy(&self, cfg: &ConnectionRoutePolicyConfig) -> Result<(), String> {
        ha_store::write_json_document(&self.policy_path, cfg)
            .map_err(|e| format!("failed to persist {}: {e}", self.policy_path.display()))?;
        *self.policy.write().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
        Ok(())
    }

    pub fn node_health_map(&self, node_id: &str) -> BTreeMap<TransportRouteKind, RouteHealthRecord> {
        let guard = self.health.read().unwrap_or_else(|e| e.into_inner());
        let mut out = BTreeMap::new();
        for kind in [
            TransportRouteKind::Lan,
            TransportRouteKind::Tailscale,
            TransportRouteKind::UdpPunch,
            TransportRouteKind::Relay,
        ] {
            if let Some(rec) = guard.get(&(node_id.to_string(), kind)) {
                out.insert(kind, rec.clone());
            }
        }
        out
    }

    pub fn record_health(
        &self,
        node_id: &str,
        kind: TransportRouteKind,
        op: RouteHealthOp,
        rtt_ms: Option<u64>,
        error: Option<&str>,
    ) -> RouteHealthRecord {
        let now = now_epoch_ms();
        let mut guard = self.health.write().unwrap_or_else(|e| e.into_inner());
        let key = (node_id.to_string(), kind);
        let prev = guard.get(&key).cloned().unwrap_or_default();
        let next = apply_route_health_event(&prev, op, now, rtt_ms, error);
        guard.insert(key, next.clone());
        next
    }

    pub fn clear_node_health(&self, node_id: &str) {
        let mut guard = self.health.write().unwrap_or_else(|e| e.into_inner());
        guard.retain(|(nid, _), _| nid != node_id);
    }

    pub fn direct_connect_timeout(&self) -> Duration {
        let ms = self
            .policy_snapshot()
            .direct_connect_timeout_ms
            .clamp(300, 15_000);
        Duration::from_millis(ms)
    }

    pub fn fast_http_client(&self) -> &reqwest::Client {
        &self.fast_http_client
    }
}

fn format_url(host: &str, port: u16) -> String {
    format!("http://{host}:{port}")
}

fn parse_transport_list(val: &Value) -> Result<Vec<TransportRouteKind>, String> {
    let arr = val
        .as_array()
        .ok_or_else(|| "defaultPriority must be an array of route kinds".to_string())?;
    let mut parsed = Vec::new();
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| "defaultPriority entries must be strings".to_string())?;
        let kind = TransportRouteKind::parse_loose(s)
            .ok_or_else(|| format!("unknown route kind `{s}`"))?;
        parsed.push(kind);
    }
    Ok(normalize_route_priority(&parsed))
}

fn parse_node_override(obj: &Value) -> Result<NodeRouteOverride, String> {
    let map = obj
        .as_object()
        .ok_or_else(|| "nodeOverride must be an object".to_string())?;
    let mut ov = NodeRouteOverride::default();
    if let Some(m) = map.get("mode").and_then(Value::as_str) {
        let m_norm = m.trim().to_ascii_lowercase();
        ov.mode = if m_norm.is_empty() {
            None
        } else {
            Some(
                RouteSelectionMode::parse_loose(&m_norm)
                    .ok_or_else(|| format!("invalid node mode `{m_norm}`"))?,
            )
        };
    }
    if let Some(p) = map.get("pinnedTransport").and_then(Value::as_str) {
        let trimmed = p.trim();
        ov.pinned_transport = if trimmed.is_empty() {
            None
        } else {
            Some(
                TransportRouteKind::parse_loose(trimmed)
                    .ok_or_else(|| format!("invalid pinnedTransport `{trimmed}`"))?,
            )
        };
    }
    if let Some(fb) = map.get("allowFallback").and_then(Value::as_bool) {
        ov.allow_fallback = Some(fb);
    }
    if let Some(u) = map.get("lanUrl").and_then(Value::as_str) {
        let t = u.trim().trim_end_matches('/');
        ov.lan_url = (!t.is_empty()).then(|| t.to_string());
    }
    if let Some(u) = map.get("tailscaleUrl").and_then(Value::as_str) {
        let t = u.trim().trim_end_matches('/');
        ov.tailscale_url = (!t.is_empty()).then(|| t.to_string());
    }
    if let Some(u) = map.get("udpEndpoint").and_then(Value::as_str) {
        let t = u.trim();
        ov.udp_endpoint = (!t.is_empty()).then(|| t.to_string());
    }
    if let Some(cp) = map.get("customPriority") {
        if !cp.is_null() {
            ov.custom_priority = Some(parse_transport_list(cp)?);
        }
    }
    Ok(ov)
}

impl KernelRuntime {
    pub fn local_network_endpoints(&self) -> (Option<String>, Option<String>, Vec<String>) {
        let port = self.gateway_port();
        let lan_url = detect_local_lan_ip().map(|ip| format_url(&ip, port));
        let ts_url = detect_local_tailscale_ip().map(|ip| format_url(&ip, port));
        let udp_cands = self.connection_routes.udp_punch.cached_stun_candidates();
        (lan_url, ts_url, udp_cands)
    }

    pub fn collect_peer_route_candidates(
        &self,
        node_id: &str,
        zt_machines: Option<&Value>,
    ) -> Vec<PeerRouteCandidate> {
        let mut out = Vec::new();
        let mut push_unique = |kind: TransportRouteKind, endpoint: String, source: &str| {
            let clean = endpoint.trim().trim_end_matches('/');
            if clean.is_empty() {
                return;
            }
            if !out
                .iter()
                .any(|c: &PeerRouteCandidate| c.kind == kind && c.endpoint == clean)
            {
                out.push(PeerRouteCandidate {
                    kind,
                    endpoint: clean.to_string(),
                    source: source.to_string(),
                });
            }
        };

        let cluster = self.read_cluster();
        if let Some(peer) = cluster.peers.get(node_id) {
            if let Some(ref lan) = peer.lan_endpoint {
                push_unique(TransportRouteKind::Lan, lan.clone(), "discovered");
            }
            if let Some(ref ts) = peer.tailscale_endpoint {
                push_unique(TransportRouteKind::Tailscale, ts.clone(), "discovered");
            }
            if let Some(ref ep) = peer.endpoint_url {
                if let Some(kind) = classify_host_route_kind(ep) {
                    push_unique(kind, ep.clone(), "discovered");
                }
            }
            for cand in &peer.udp_candidates {
                push_unique(TransportRouteKind::UdpPunch, format!("udp://{cand}"), "stun");
            }
        }
        drop(cluster);

        if let Some(arr) = zt_machines
            .and_then(|v| v.get("machines"))
            .and_then(Value::as_array)
        {
            if let Some(m) = arr
                .iter()
                .find(|m| m.get("deviceId").and_then(Value::as_str) == Some(node_id))
            {
                if let Some(lan_url) = m.get("lanUrl").and_then(Value::as_str) {
                    push_unique(TransportRouteKind::Lan, lan_url.to_string(), "zterm");
                }
                if let Some(ts_url) = m.get("tailscaleUrl").and_then(Value::as_str) {
                    push_unique(TransportRouteKind::Tailscale, ts_url.to_string(), "zterm");
                }
                let online = m.get("online").and_then(Value::as_bool).unwrap_or(false);
                if online {
                    push_unique(
                        TransportRouteKind::UdpPunch,
                        format!("udp://{node_id}"),
                        "zterm",
                    );
                    push_unique(
                        TransportRouteKind::Relay,
                        format!("zterm-relay://{node_id}"),
                        "zterm",
                    );
                }
            }
        } else {
            // Always register relay fallback candidate when peer is known in cluster state.
            let known_in_cluster = self.read_cluster().peers.contains_key(node_id);
            if known_in_cluster {
                push_unique(
                    TransportRouteKind::UdpPunch,
                    format!("udp://{node_id}"),
                    "zterm",
                );
                push_unique(
                    TransportRouteKind::Relay,
                    format!("zterm-relay://{node_id}"),
                    "zterm",
                );
            }
        }
        out
    }

    pub fn plan_routes_for_node(
        &self,
        node_id: &str,
        zt_machines: Option<&Value>,
    ) -> NodeRoutePlan {
        let policy = self.connection_routes.policy_snapshot();
        let discovered = self.collect_peer_route_candidates(node_id, zt_machines);
        let health = self.connection_routes.node_health_map(node_id);
        plan_node_routes(node_id, &policy, &discovered, &health, now_epoch_ms())
            .unwrap_or_else(|err| {
                eprintln!("[connection_route] plan error for {node_id}: {err}");
                NodeRoutePlan {
                    node_id: node_id.to_string(),
                    effective_mode: policy.default_mode,
                    pinned_transport: policy.manual_transport,
                    allow_fallback: policy.allow_manual_fallback,
                    selected: None,
                    ordered_candidates: Vec::new(),
                }
            })
    }

    pub fn route_summary_json(&self, node_id: &str, zt_machines: Option<&Value>) -> Value {
        let plan = self.plan_routes_for_node(node_id, zt_machines);
        json!({
            "mode": plan.effective_mode,
            "pinnedTransport": plan.pinned_transport,
            "allowFallback": plan.allow_fallback,
            "activeTransport": plan.selected.as_ref().map(|s| s.kind),
            "activeLabel": plan.selected.as_ref().map(|s| s.kind.display_label()),
            "activeEndpoint": plan.selected.as_ref().map(|s| s.endpoint.as_str()),
            "rttMs": plan.selected.as_ref().and_then(|s| s.health.rtt_ms),
            "healthStatus": plan.selected.as_ref().map(|s| s.health.status),
            "candidatesCount": plan.ordered_candidates.len(),
        })
    }

    /// Executes an HTTP request against a remote peer following the route plan
    /// (`UDP P2P hole-punch -> Tailscale -> Relay -> LAN fallback`) or manual pin policy.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_routed_node_http(
        self: &Arc<Self>,
        node_id: &str,
        method: &str,
        path: &str,
        query: Option<&str>,
        headers: &BTreeMap<String, String>,
        body: &[u8],
        hop: u8,
    ) -> Result<RoutedHttpResponse, String> {
        let zt_machines = self.zterm_list_machines().await;
        let plan = self.plan_routes_for_node(node_id, Some(&zt_machines));
        let eligible: Vec<_> = plan
            .ordered_candidates
            .iter()
            .filter(|c| c.eligible)
            .cloned()
            .collect();

        if eligible.is_empty() {
            let reason = if plan.effective_mode == RouteSelectionMode::Manual {
                format!(
                    "manual pin {:?} has no eligible candidate (allowFallback={})",
                    plan.pinned_transport, plan.allow_fallback
                )
            } else {
                format!("no reachable route candidates for node `{node_id}`")
            };
            return Err(reason);
        }

        let clean_path = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{path}")
        };
        let query_suffix = query
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default();
        let timeout = self.connection_routes.direct_connect_timeout();
        let mut attempted = Vec::new();
        let mut errors = Vec::new();

        for cand in eligible {
            match cand.kind {
                TransportRouteKind::Lan | TransportRouteKind::Tailscale => {
                    let url = format!("{}{}{}", cand.endpoint.trim_end_matches('/'), clean_path, query_suffix);
                    let Ok(req_method) = reqwest::Method::from_bytes(method.as_bytes()) else {
                        return Err(format!("invalid HTTP method `{method}`"));
                    };
                    let mut builder = self
                        .connection_routes
                        .fast_http_client()
                        .request(req_method, &url)
                        .timeout(Duration::from_secs(20).max(timeout));
                    for (k, v) in headers {
                        builder = builder.header(k.as_str(), v.as_str());
                    }
                    builder = builder.header("x-ha-proxy-hop", (hop + 1).to_string());
                    if !body.is_empty() {
                        builder = builder.body(body.to_vec());
                    }
                    attempted.push(format!("{}:{}", cand.kind.as_wire_header(), cand.endpoint));
                    let started = Instant::now();
                    match builder.send().await {
                        Ok(resp) => {
                            let status = resp.status().as_u16();
                            let content_type = resp
                                .headers()
                                .get(reqwest::header::CONTENT_TYPE)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("application/json; charset=utf-8")
                                .to_string();
                            match resp.bytes().await {
                                Ok(bytes) => {
                                    let rtt_ms = started.elapsed().as_millis() as u64;
                                    self.connection_routes.record_health(
                                        node_id,
                                        cand.kind,
                                        RouteHealthOp::RequestSucceeded,
                                        Some(rtt_ms),
                                        None,
                                    );
                                    return Ok(RoutedHttpResponse {
                                        status,
                                        content_type,
                                        body: bytes.to_vec(),
                                        transport: cand.kind,
                                        mode: plan.effective_mode,
                                        rtt_ms,
                                        attempted,
                                    });
                                }
                                Err(err) => {
                                    let msg = err.to_string();
                                    self.connection_routes.record_health(
                                        node_id,
                                        cand.kind,
                                        RouteHealthOp::RequestFailed,
                                        None,
                                        Some(&msg),
                                    );
                                    errors.push(format!("{} body error: {msg}", cand.kind.as_wire_header()));
                                }
                            }
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            self.connection_routes.record_health(
                                node_id,
                                cand.kind,
                                RouteHealthOp::RequestFailed,
                                None,
                                Some(&msg),
                            );
                            errors.push(format!("{}: {msg}", cand.kind.as_wire_header()));
                        }
                    }
                }
                TransportRouteKind::UdpPunch => {
                    attempted.push(format!("udp-punch:{}", cand.endpoint));
                    let policy = self.connection_routes.policy_snapshot();
                    let static_override = cand
                        .endpoint
                        .strip_prefix("udp://")
                        .filter(|s| s.parse::<std::net::SocketAddr>().is_ok());
                    let started = Instant::now();
                    let punch_res = self
                        .connection_routes
                        .udp_punch
                        .initiate_udp_punch(
                            self,
                            node_id,
                            &policy.stun_servers,
                            static_override,
                        )
                        .await;
                    if let Err(err) = punch_res {
                        self.connection_routes.record_health(
                            node_id,
                            TransportRouteKind::UdpPunch,
                            RouteHealthOp::RequestFailed,
                            None,
                            Some(&err),
                        );
                        errors.push(format!("udp-punch handshake: {err}"));
                        continue;
                    }
                    let tunnel_req = ZTermHttpTunnelRequest {
                        request_id: format!("ureq-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
                        method: method.to_string(),
                        path: clean_path.clone(),
                        query: query.map(ToString::to_string),
                        headers: headers.clone(),
                        body_utf8: (!body.is_empty())
                            .then(|| String::from_utf8_lossy(body).to_string()),
                    };
                    match self
                        .connection_routes
                        .udp_punch
                        .proxy_http_via_udp(node_id, &tunnel_req)
                        .await
                    {
                        Ok(tresp) => {
                            let rtt_ms = started.elapsed().as_millis() as u64;
                            self.connection_routes.record_health(
                                node_id,
                                TransportRouteKind::UdpPunch,
                                RouteHealthOp::RequestSucceeded,
                                Some(rtt_ms),
                                None,
                            );
                            return Ok(RoutedHttpResponse {
                                status: tresp.status,
                                content_type: tresp.content_type,
                                body: tresp.body_utf8.unwrap_or_default().into_bytes(),
                                transport: TransportRouteKind::UdpPunch,
                                mode: plan.effective_mode,
                                rtt_ms,
                                attempted,
                            });
                        }
                        Err(err) => {
                            self.connection_routes.udp_punch.drop_active_session(node_id);
                            self.connection_routes.record_health(
                                node_id,
                                TransportRouteKind::UdpPunch,
                                RouteHealthOp::RequestFailed,
                                None,
                                Some(&err),
                            );
                            errors.push(format!("udp-punch proxy: {err}"));
                        }
                    }
                }
                TransportRouteKind::Relay => {
                    attempted.push(format!("relay:{node_id}"));
                    let tunnel_req = ZTermHttpTunnelRequest {
                        request_id: format!("hreq-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
                        method: method.to_string(),
                        path: clean_path.clone(),
                        query: query.map(ToString::to_string),
                        headers: headers.clone(),
                        body_utf8: (!body.is_empty())
                            .then(|| String::from_utf8_lossy(body).to_string()),
                    };
                    let started = Instant::now();
                    match self.proxy_http_via_zterm(node_id, tunnel_req).await {
                        Ok(tresp) => {
                            let rtt_ms = started.elapsed().as_millis() as u64;
                            self.connection_routes.record_health(
                                node_id,
                                TransportRouteKind::Relay,
                                RouteHealthOp::RequestSucceeded,
                                Some(rtt_ms),
                                None,
                            );
                            return Ok(RoutedHttpResponse {
                                status: tresp.status,
                                content_type: tresp.content_type,
                                body: tresp.body_utf8.unwrap_or_default().into_bytes(),
                                transport: TransportRouteKind::Relay,
                                mode: plan.effective_mode,
                                rtt_ms,
                                attempted,
                            });
                        }
                        Err(err) => {
                            self.connection_routes.record_health(
                                node_id,
                                TransportRouteKind::Relay,
                                RouteHealthOp::RequestFailed,
                                None,
                                Some(&err),
                            );
                            errors.push(format!("relay: {err}"));
                        }
                    }
                }
            }
        }

        Err(format!(
            "all eligible routes failed for `{node_id}`: {}",
            errors.join("; ")
        ))
    }

    pub async fn probe_node_routes(
        self: &Arc<Self>,
        node_id: &str,
        include_udp_punch: bool,
    ) -> Value {
        let zt_machines = self.zterm_list_machines().await;
        let policy = self.connection_routes.policy_snapshot();
        let before_plan = self.plan_routes_for_node(node_id, Some(&zt_machines));
        let before_rank = before_plan
            .selected
            .as_ref()
            .and_then(|s| policy.default_priority.iter().position(|k| *k == s.kind))
            .unwrap_or(usize::MAX);
        let timeout = self.connection_routes.direct_connect_timeout();
        let mut results = Vec::new();
        let mut upgraded = false;
        let mut udp_punch_attempted = false;

        for cand in &before_plan.ordered_candidates {
            let cand_rank = policy
                .default_priority
                .iter()
                .position(|k| *k == cand.kind)
                .unwrap_or(usize::MAX);
            match cand.kind {
                TransportRouteKind::Lan | TransportRouteKind::Tailscale => {
                    let url = format!("{}/api/health", cand.endpoint.trim_end_matches('/'));
                    let started = Instant::now();
                    let ok_res = self
                        .connection_routes
                        .fast_http_client()
                        .get(&url)
                        .timeout(timeout)
                        .send()
                        .await;
                    match ok_res {
                        Ok(r) if r.status().is_success() => {
                            let rtt = started.elapsed().as_millis() as u64;
                            self.connection_routes.record_health(
                                node_id,
                                cand.kind,
                                RouteHealthOp::ProbeSucceeded,
                                Some(rtt),
                                None,
                            );
                            if matches!(
                                evaluate_route_upgrade_policy(
                                    before_plan.effective_mode,
                                    cand_rank < before_rank,
                                    true,
                                ),
                                Ok(RouteUpgradeDecision::Upgrade)
                            ) {
                                upgraded = true;
                            }
                            results.push(json!({
                                "kind": cand.kind,
                                "endpoint": cand.endpoint,
                                "ok": true,
                                "rttMs": rtt,
                            }));
                        }
                        Ok(r) => {
                            let err = format!("HTTP {}", r.status());
                            self.connection_routes.record_health(
                                node_id,
                                cand.kind,
                                RouteHealthOp::ProbeFailed,
                                None,
                                Some(&err),
                            );
                            results.push(json!({
                                "kind": cand.kind,
                                "endpoint": cand.endpoint,
                                "ok": false,
                                "error": err,
                            }));
                        }
                        Err(e) => {
                            let err = e.to_string();
                            self.connection_routes.record_health(
                                node_id,
                                cand.kind,
                                RouteHealthOp::ProbeFailed,
                                None,
                                Some(&err),
                            );
                            results.push(json!({
                                "kind": cand.kind,
                                "endpoint": cand.endpoint,
                                "ok": false,
                                "error": err,
                            }));
                        }
                    }
                }
                TransportRouteKind::UdpPunch => {
                    if !include_udp_punch || !policy.udp_punch_enabled || udp_punch_attempted {
                        continue;
                    }
                    udp_punch_attempted = true;
                    let static_ov = cand
                        .endpoint
                        .strip_prefix("udp://")
                        .filter(|s| s.parse::<std::net::SocketAddr>().is_ok());
                    let res = match self
                        .connection_routes
                        .udp_punch
                        .active_peer_rtt_ms(node_id)
                    {
                        Some(_) => self
                            .connection_routes
                            .udp_punch
                            .probe_active_session(node_id)
                            .await,
                        None => self
                            .connection_routes
                            .udp_punch
                            .initiate_udp_punch(self, node_id, &policy.stun_servers, static_ov)
                            .await
                            .map(|(_, rtt)| rtt),
                    };
                    match res {
                        Ok(rtt) => {
                            self.connection_routes.record_health(
                                node_id,
                                TransportRouteKind::UdpPunch,
                                RouteHealthOp::ProbeSucceeded,
                                Some(rtt),
                                None,
                            );
                            if matches!(
                                evaluate_route_upgrade_policy(
                                    before_plan.effective_mode,
                                    cand_rank < before_rank,
                                    true,
                                ),
                                Ok(RouteUpgradeDecision::Upgrade)
                            ) {
                                upgraded = true;
                            }
                            results.push(json!({
                                "kind": cand.kind,
                                "endpoint": cand.endpoint,
                                "ok": true,
                                "rttMs": rtt,
                            }));
                        }
                        Err(err) => {
                            self.connection_routes.record_health(
                                node_id,
                                TransportRouteKind::UdpPunch,
                                RouteHealthOp::ProbeFailed,
                                None,
                                Some(&err),
                            );
                            results.push(json!({
                                "kind": cand.kind,
                                "endpoint": cand.endpoint,
                                "ok": false,
                                "error": err,
                            }));
                        }
                    }
                }
                TransportRouteKind::Relay => {
                    let online = zt_machines
                        .get("machines")
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            arr.iter().find(|m| {
                                m.get("deviceId").and_then(Value::as_str) == Some(node_id)
                            })
                        })
                        .and_then(|m| m.get("online"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    results.push(json!({
                        "kind": cand.kind,
                        "endpoint": cand.endpoint,
                        "ok": online,
                    }));
                }
            }
        }

        let after_plan = self.plan_routes_for_node(node_id, Some(&zt_machines));
        json!({
            "ok": true,
            "nodeId": node_id,
            "upgraded": upgraded,
            "probes": results,
            "plan": after_plan,
        })
    }

    pub fn update_connection_route_policy(&self, body: &Value) -> Result<Value, String> {
        let mut policy = self.connection_routes.policy_snapshot();
        if let Some(m) = body.get("defaultMode").and_then(Value::as_str) {
            let normalized = m.trim().to_ascii_lowercase();
            policy.default_mode = RouteSelectionMode::parse_loose(&normalized)
                .ok_or_else(|| format!("invalid defaultMode `{normalized}`"))?;
        }
        if let Some(prio) = body.get("defaultPriority") {
            if !prio.is_null() {
                policy.default_priority = parse_transport_list(prio)?;
            }
        }
        if let Some(mt) = body.get("manualTransport").and_then(Value::as_str) {
            let t = mt.trim();
            policy.manual_transport = if t.is_empty() {
                None
            } else {
                Some(
                    TransportRouteKind::parse_loose(t)
                        .ok_or_else(|| format!("invalid manualTransport `{t}`"))?,
                )
            };
        }
        if let Some(fb) = body.get("allowManualFallback").and_then(Value::as_bool) {
            policy.allow_manual_fallback = fb;
        }
        if let Some(udp) = body.get("udpPunchEnabled").and_then(Value::as_bool) {
            policy.udp_punch_enabled = udp;
        }
        if let Some(stuns) = body.get("stunServers").and_then(Value::as_array) {
            let cleaned: Vec<String> = stuns
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect();
            if !cleaned.is_empty() {
                policy.stun_servers = cleaned;
            }
        }
        if let Some(ms) = body.get("directConnectTimeoutMs").and_then(Value::as_u64) {
            policy.direct_connect_timeout_ms = ms.clamp(300, 15_000);
        } else if policy.direct_connect_timeout_ms == 0 {
            policy.direct_connect_timeout_ms = DEFAULT_DIRECT_CONNECT_TIMEOUT_MS;
        }
        if let Some(secs) = body.get("probeIntervalSecs").and_then(Value::as_u64) {
            policy.probe_interval_secs = secs.clamp(5, 600);
        } else if policy.probe_interval_secs == 0 {
            policy.probe_interval_secs = DEFAULT_PROBE_INTERVAL_SECS;
        }

        if let Some(node_id) = body
            .get("nodeId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if body
                .get("clearNodeOverride")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                policy.nodes.remove(node_id);
                self.connection_routes.clear_node_health(node_id);
            } else if let Some(ov_val) = body.get("nodeOverride") {
                let ov = parse_node_override(ov_val)?;
                policy.nodes.insert(node_id.to_string(), ov);
                self.connection_routes.clear_node_health(node_id);
            }
        }

        self.connection_routes.save_policy(&policy)?;
        let out = json!({
            "ok": true,
            "policy": policy,
        });
        self.broadcast_update("connection_route.updated", out.clone());
        Ok(out)
    }

    pub async fn connection_route_status_json(&self, node_filter: Option<&str>) -> Value {
        let policy = self.connection_routes.policy_snapshot();
        let (lan_url, tailscale_url, udp_candidates) = self.local_network_endpoints();
        let zt_machines = self.zterm_list_machines().await;

        let mut node_ids: Vec<String> = Vec::new();
        let local_id = self.local_node_id();
        {
            let cluster = self.read_cluster();
            for nid in cluster.peers.keys() {
                if !node_ids.contains(nid) {
                    node_ids.push(nid.clone());
                }
            }
        }
        if let Some(arr) = zt_machines
            .get("machines")
            .and_then(Value::as_array)
        {
            for m in arr {
                if let Some(id) = m.get("deviceId").and_then(Value::as_str) {
                    let has_ha = m.get("hasHumanAgent").and_then(Value::as_bool).unwrap_or(false);
                    if id != local_id && has_ha && !node_ids.contains(&id.to_string()) {
                        node_ids.push(id.to_string());
                    }
                }
            }
        }
        for nid in policy.nodes.keys() {
            if !node_ids.contains(nid) {
                node_ids.push(nid.clone());
            }
        }
        if let Some(f) = parse_gate::first_non_empty(&[node_filter.as_deref()]) {
            node_ids.retain(|id| id == f);
        }

        let plans: Vec<NodeRoutePlan> = node_ids
            .iter()
            .map(|id| self.plan_routes_for_node(id, Some(&zt_machines)))
            .collect();

        json!({
            "ok": true,
            "local": {
                "nodeId": local_id,
                "lanUrl": lan_url,
                "tailscaleUrl": tailscale_url,
                "udpPort": self.connection_routes.udp_punch.local_port(),
                "udpCandidates": udp_candidates,
            },
            "policy": policy,
            "nodes": plans,
        })
    }

    pub(crate) fn spawn_connection_route_prober_loop(self: &Arc<Self>) {
        self.connection_routes.udp_punch.bind_runtime(self);
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let mut tick: u64 = 0;
            loop {
                let policy = rt.connection_routes.policy_snapshot();
                let low_power = rt.power_mode_config().enabled;
                let base_secs = policy.probe_interval_secs.clamp(5, 600);
                let sleep_secs = if low_power { base_secs.max(60) } else { base_secs };
                tokio::time::sleep(Duration::from_secs(sleep_secs)).await;
                if rt.is_restarting_freeze() {
                    continue;
                }
                let peer_ids: Vec<String> = rt.read_cluster().peers.keys().cloned().collect();
                let zt_machines = rt.zterm_list_machines().await;
                let preferred = policy.default_priority.first().copied();
                for pid in peer_ids {
                    // ZTerm-style auto recovery: when serving on a lower-tier fallback,
                    // periodically re-probe the preferred P2P route so connections upgrade back
                    // automatically once the direct hole-punch becomes reachable again.
                    let plan = rt.plan_routes_for_node(&pid, Some(&zt_machines));
                    let selected = plan.selected.as_ref().map(|s| s.kind);
                    let probe_udp = policy.udp_punch_enabled
                        && selected != preferred
                        && (!low_power || tick % 4 == 0);
                    drop(rt.probe_node_routes(&pid, probe_udp).await);
                }
                tick = tick.wrapping_add(1);
            }
        });
    }
}
