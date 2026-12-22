//! Pure Zero-IO Ontology-Bound FSM, Policy Scorer & STUN/UDP Frame Codec for
//! 4-Tier Multi-Path Connection Routing (`LAN -> Tailscale -> UDP Hole-Punch -> Relay`).
//!
//! Zero `std::net` or IO calls live here so `ha-operators/build.rs` G7 stays strictly pure.

use super::table_engine::{
    declare_ontology_transitions, ontology_evaluate_transition, TransitionRule,
};
use appsdk_table_engine::find_rule;
use pipeline_runtime::operators::parse_gate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DEFAULT_DIRECT_CONNECT_TIMEOUT_MS: u64 = 1_500;
pub const DEFAULT_PROBE_INTERVAL_SECS: u64 = 30;
pub const DEFAULT_UDP_MAX_CHUNK_BYTES: usize = 900;
pub const DEFAULT_STUN_SERVERS: &[&str] = &[
    "stun.cloudflare.com:3478",
    "stun.l.google.com:19302",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportRouteKind {
    Lan,
    Tailscale,
    UdpPunch,
    Relay,
}

struct TransportRouteKindRule {
    kind: TransportRouteKind,
    wire: &'static str,
    display_label: &'static str,
    aliases: &'static [&'static str],
}

// @table:decisions object=TransportRouteKind module=connection_route_fsm
const TRANSPORT_ROUTE_KIND_TABLE: &[TransportRouteKindRule] = &[
    TransportRouteKindRule {
        kind: TransportRouteKind::Lan,
        wire: "lan",
        display_label: "LAN 直连",
        aliases: &["lan", "lan_direct"],
    },
    TransportRouteKindRule {
        kind: TransportRouteKind::Tailscale,
        wire: "tailscale",
        display_label: "Tailscale",
        aliases: &["tailscale", "ts"],
    },
    TransportRouteKindRule {
        kind: TransportRouteKind::UdpPunch,
        wire: "udp-punch",
        display_label: "UDP 打洞",
        aliases: &["udp", "udp_punch", "udppunch", "p2p"],
    },
    TransportRouteKindRule {
        kind: TransportRouteKind::Relay,
        wire: "relay",
        display_label: "Relay 中继",
        aliases: &["relay", "zterm_relay", "zterm_tunnel"],
    },
];

fn transport_route_kind_rule(kind: TransportRouteKind) -> &'static TransportRouteKindRule {
    find_rule(TRANSPORT_ROUTE_KIND_TABLE, |rule| rule.kind == kind)
        .expect("TRANSPORT_ROUTE_KIND_TABLE rules must be disjoint")
        .expect("TRANSPORT_ROUTE_KIND_TABLE covers every transport route kind")
}

impl TransportRouteKind {
    pub fn as_wire_header(self) -> &'static str {
        transport_route_kind_rule(self).wire
    }

    pub fn display_label(self) -> &'static str {
        transport_route_kind_rule(self).display_label
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
        find_rule(TRANSPORT_ROUTE_KIND_TABLE, |rule| {
            rule.aliases.iter().any(|alias| *alias == normalized)
        })
        .expect("TRANSPORT_ROUTE_KIND_TABLE aliases must be unique")
        .map(|rule| rule.kind)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RouteSelectionMode {
    #[default]
    Auto,
    Manual,
}

struct RouteSelectionModeRule {
    mode: RouteSelectionMode,
    wire: &'static str,
    aliases: &'static [&'static str],
}

// @table:decisions object=RouteSelectionMode module=connection_route_fsm
const ROUTE_SELECTION_MODE_TABLE: &[RouteSelectionModeRule] = &[
    RouteSelectionModeRule {
        mode: RouteSelectionMode::Auto,
        wire: "auto",
        aliases: &["auto"],
    },
    RouteSelectionModeRule {
        mode: RouteSelectionMode::Manual,
        wire: "manual",
        aliases: &["manual"],
    },
];

impl RouteSelectionMode {
    pub fn as_wire_header(self) -> &'static str {
        find_rule(ROUTE_SELECTION_MODE_TABLE, |rule| rule.mode == self)
            .expect("ROUTE_SELECTION_MODE_TABLE rules must be disjoint")
            .expect("ROUTE_SELECTION_MODE_TABLE covers every route selection mode")
            .wire
    }

    pub fn parse_loose(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        find_rule(ROUTE_SELECTION_MODE_TABLE, |rule| {
            rule.aliases.iter().any(|alias| *alias == normalized)
        })
        .expect("ROUTE_SELECTION_MODE_TABLE aliases must be unique")
        .map(|rule| rule.mode)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RouteHealthStatus {
    #[default]
    Unknown,
    Probing,
    Healthy,
    Degraded,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteHealthOp {
    StartProbe,
    ProbeSucceeded,
    ProbeFailed,
    RequestSucceeded,
    RequestFailed,
    CooldownExpired,
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteHealthRecord {
    pub status: RouteHealthStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until_ms: Option<u64>,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRouteOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RouteSelectionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_transport: Option<TransportRouteKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_fallback: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tailscale_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_priority: Option<Vec<TransportRouteKind>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionRoutePolicyConfig {
    #[serde(default)]
    pub default_mode: RouteSelectionMode,
    #[serde(default = "default_route_priority_vec")]
    pub default_priority: Vec<TransportRouteKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_transport: Option<TransportRouteKind>,
    #[serde(default)]
    pub allow_manual_fallback: bool,
    #[serde(default = "default_true")]
    pub udp_punch_enabled: bool,
    #[serde(default = "default_stun_servers_vec")]
    pub stun_servers: Vec<String>,
    #[serde(default = "default_connect_timeout_ms")]
    pub direct_connect_timeout_ms: u64,
    #[serde(default = "default_probe_interval_secs")]
    pub probe_interval_secs: u64,
    #[serde(default)]
    pub nodes: BTreeMap<String, NodeRouteOverride>,
}

fn default_true() -> bool {
    true
}
fn default_connect_timeout_ms() -> u64 {
    DEFAULT_DIRECT_CONNECT_TIMEOUT_MS
}
fn default_probe_interval_secs() -> u64 {
    DEFAULT_PROBE_INTERVAL_SECS
}
fn default_route_priority_vec() -> Vec<TransportRouteKind> {
    DEFAULT_ROUTE_PRIORITY_TABLE.to_vec()
}
fn default_stun_servers_vec() -> Vec<String> {
    DEFAULT_STUN_SERVERS.iter().map(|s| (*s).to_string()).collect()
}

impl Default for ConnectionRoutePolicyConfig {
    fn default() -> Self {
        Self {
            default_mode: RouteSelectionMode::Auto,
            default_priority: default_route_priority_vec(),
            manual_transport: None,
            allow_manual_fallback: false,
            udp_punch_enabled: true,
            stun_servers: default_stun_servers_vec(),
            direct_connect_timeout_ms: DEFAULT_DIRECT_CONNECT_TIMEOUT_MS,
            probe_interval_secs: DEFAULT_PROBE_INTERVAL_SECS,
            nodes: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRouteCandidate {
    pub kind: TransportRouteKind,
    pub endpoint: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedRouteEntry {
    pub kind: TransportRouteKind,
    pub endpoint: String,
    pub source: String,
    pub eligible: bool,
    pub tier_cost: i32,
    pub health_cost: i32,
    pub total_cost: i32,
    pub health: RouteHealthRecord,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRoutePlan {
    pub node_id: String,
    pub effective_mode: RouteSelectionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_transport: Option<TransportRouteKind>,
    pub allow_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<PlannedRouteEntry>,
    pub ordered_candidates: Vec<PlannedRouteEntry>,
}

/// Default 4-tier route priority order (`LAN -> Tailscale -> UDP Hole-Punch -> Relay`).
pub const DEFAULT_ROUTE_PRIORITY_TABLE: &[TransportRouteKind] = &[
    TransportRouteKind::Lan,
    TransportRouteKind::Tailscale,
    TransportRouteKind::UdpPunch,
    TransportRouteKind::Relay,
];

// @table:transitions object=ConnectionRouteState module=connection_route_fsm_op initial=Unknown
pub(crate) const CONNECTION_ROUTE_TRANSITIONS: &[TransitionRule<RouteHealthStatus, RouteHealthOp>] = &[
    TransitionRule::new(RouteHealthStatus::Unknown, RouteHealthOp::StartProbe, RouteHealthStatus::Probing),
    TransitionRule::new(RouteHealthStatus::Unknown, RouteHealthOp::ProbeSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Unknown, RouteHealthOp::RequestSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Unknown, RouteHealthOp::ProbeFailed, RouteHealthStatus::Failed),
    TransitionRule::new(RouteHealthStatus::Unknown, RouteHealthOp::RequestFailed, RouteHealthStatus::Degraded),
    TransitionRule::new(RouteHealthStatus::Probing, RouteHealthOp::ProbeSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Probing, RouteHealthOp::ProbeFailed, RouteHealthStatus::Failed),
    TransitionRule::new(RouteHealthStatus::Healthy, RouteHealthOp::StartProbe, RouteHealthStatus::Probing),
    TransitionRule::new(RouteHealthStatus::Healthy, RouteHealthOp::ProbeSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Healthy, RouteHealthOp::RequestSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Healthy, RouteHealthOp::RequestFailed, RouteHealthStatus::Degraded),
    TransitionRule::new(RouteHealthStatus::Healthy, RouteHealthOp::ProbeFailed, RouteHealthStatus::Failed),
    TransitionRule::new(RouteHealthStatus::Degraded, RouteHealthOp::StartProbe, RouteHealthStatus::Probing),
    TransitionRule::new(RouteHealthStatus::Degraded, RouteHealthOp::ProbeSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Degraded, RouteHealthOp::RequestSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Degraded, RouteHealthOp::RequestFailed, RouteHealthStatus::Failed),
    TransitionRule::new(RouteHealthStatus::Degraded, RouteHealthOp::ProbeFailed, RouteHealthStatus::Failed),
    TransitionRule::new(RouteHealthStatus::Degraded, RouteHealthOp::CooldownExpired, RouteHealthStatus::Unknown),
    TransitionRule::new(RouteHealthStatus::Failed, RouteHealthOp::StartProbe, RouteHealthStatus::Probing),
    TransitionRule::new(RouteHealthStatus::Failed, RouteHealthOp::ProbeSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Failed, RouteHealthOp::RequestSucceeded, RouteHealthStatus::Healthy),
    TransitionRule::new(RouteHealthStatus::Failed, RouteHealthOp::ProbeFailed, RouteHealthStatus::Failed),
    TransitionRule::new(RouteHealthStatus::Failed, RouteHealthOp::RequestFailed, RouteHealthStatus::Failed),
    TransitionRule::new(RouteHealthStatus::Failed, RouteHealthOp::CooldownExpired, RouteHealthStatus::Unknown),
    TransitionRule::new(RouteHealthStatus::Unknown, RouteHealthOp::Reset, RouteHealthStatus::Unknown),
    TransitionRule::new(RouteHealthStatus::Probing, RouteHealthOp::Reset, RouteHealthStatus::Unknown),
    TransitionRule::new(RouteHealthStatus::Healthy, RouteHealthOp::Reset, RouteHealthStatus::Unknown),
    TransitionRule::new(RouteHealthStatus::Degraded, RouteHealthOp::Reset, RouteHealthStatus::Unknown),
    TransitionRule::new(RouteHealthStatus::Failed, RouteHealthOp::Reset, RouteHealthStatus::Unknown),
];

declare_ontology_transitions!(
    pub(crate) fn connection_route_transitions(
        "ConnectionRouteState",
        CONNECTION_ROUTE_TRANSITIONS: TransitionRule<RouteHealthStatus, RouteHealthOp>
    )
);

pub fn evaluate_route_health_transition(
    status: RouteHealthStatus,
    op: RouteHealthOp,
) -> Result<RouteHealthStatus, String> {
    ontology_evaluate_transition(
        connection_route_transitions(),
        status,
        op,
        &(),
        |_, _| "invalid ConnectionRouteState transition",
    )
}

#[derive(Debug, Clone, Copy)]
pub struct RouteCooldownRule {
    pub min_failures: u32,
    pub max_failures: Option<u32>,
    pub cooldown_ms: u64,
}

// @table:config object=RouteCooldownBackoff module=connection_route_fsm_op
pub const ROUTE_COOLDOWN_BACKOFF_TABLE: &[RouteCooldownRule] = &[
    RouteCooldownRule { min_failures: 1, max_failures: Some(1), cooldown_ms: 10_000 },
    RouteCooldownRule { min_failures: 2, max_failures: Some(2), cooldown_ms: 30_000 },
    RouteCooldownRule { min_failures: 3, max_failures: None, cooldown_ms: 60_000 },
];

pub fn resolve_route_cooldown_ms(consecutive_failures: u32) -> u64 {
    if consecutive_failures == 0 {
        return 0;
    }
    appsdk_table_engine::find_rule(ROUTE_COOLDOWN_BACKOFF_TABLE, |r| {
        consecutive_failures >= r.min_failures
            && r.max_failures.is_none_or(|m| consecutive_failures <= m)
    })
    .ok()
    .flatten()
    .map(|r| r.cooldown_ms)
    .unwrap_or(60_000)
}

pub fn apply_route_health_event(
    prev: &RouteHealthRecord,
    op: RouteHealthOp,
    now_ms: u64,
    rtt_ms: Option<u64>,
    error: Option<&str>,
) -> RouteHealthRecord {
    let next_status = evaluate_route_health_transition(prev.status, op).unwrap_or(prev.status);
    let mut next = prev.clone();
    next.status = next_status;
    match op {
        RouteHealthOp::ProbeSucceeded | RouteHealthOp::RequestSucceeded => {
            next.rtt_ms = rtt_ms.or(prev.rtt_ms);
            next.last_success_ms = Some(now_ms);
            next.cooldown_until_ms = None;
            next.consecutive_failures = 0;
            next.last_error = None;
        }
        RouteHealthOp::ProbeFailed | RouteHealthOp::RequestFailed => {
            let streak = prev.consecutive_failures.saturating_add(1);
            next.consecutive_failures = streak;
            next.last_failure_ms = Some(now_ms);
            next.cooldown_until_ms = Some(now_ms.saturating_add(resolve_route_cooldown_ms(streak)));
            next.last_error = error.map(|s| s.chars().take(200).collect());
        }
        RouteHealthOp::CooldownExpired => {
            next.cooldown_until_ms = None;
        }
        RouteHealthOp::Reset => {
            return RouteHealthRecord::default();
        }
        RouteHealthOp::StartProbe => {}
    }
    next
}

#[derive(Debug, Clone, Copy)]
pub struct RouteAdmissionRule {
    pub is_udp_disabled: Option<bool>,
    pub is_manual_mode: Option<bool>,
    pub matches_pin: Option<bool>,
    pub allow_fallback: Option<bool>,
    pub in_cooldown: Option<bool>,
    pub status: Option<RouteHealthStatus>,
    pub eligible: bool,
    pub health_cost: i32,
    pub pin_bonus: i32,
    pub reason: &'static str,
}

// @table:decisions object=RouteCandidateAdmission module=connection_route_fsm_op
pub const ROUTE_CANDIDATE_ADMISSION_TABLE: &[RouteAdmissionRule] = &[
    RouteAdmissionRule {
        is_udp_disabled: Some(true),
        is_manual_mode: None,
        matches_pin: None,
        allow_fallback: None,
        in_cooldown: None,
        status: None,
        eligible: false,
        health_cost: 9_000,
        pin_bonus: 0,
        reason: "udp_punch_disabled",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(true),
        matches_pin: Some(false),
        allow_fallback: Some(false),
        in_cooldown: None,
        status: None,
        eligible: false,
        health_cost: 5_000,
        pin_bonus: 0,
        reason: "manual_pin_excluded_no_fallback",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(true),
        matches_pin: Some(true),
        allow_fallback: None,
        in_cooldown: Some(true),
        status: None,
        eligible: true,
        health_cost: 400,
        pin_bonus: -10_000,
        reason: "manual_pin_cooldown_override",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(true),
        matches_pin: Some(true),
        allow_fallback: None,
        in_cooldown: Some(false),
        status: None,
        eligible: true,
        health_cost: 0,
        pin_bonus: -10_000,
        reason: "manual_pin_primary",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(true),
        matches_pin: Some(false),
        allow_fallback: Some(true),
        in_cooldown: Some(true),
        status: None,
        eligible: false,
        health_cost: 800,
        pin_bonus: 0,
        reason: "fallback_cooldown",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(true),
        matches_pin: Some(false),
        allow_fallback: Some(true),
        in_cooldown: Some(false),
        status: None,
        eligible: true,
        health_cost: 50,
        pin_bonus: 0,
        reason: "manual_fallback_candidate",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(false),
        matches_pin: None,
        allow_fallback: None,
        in_cooldown: Some(true),
        status: None,
        eligible: false,
        health_cost: 800,
        pin_bonus: 0,
        reason: "cooldown_active",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(false),
        matches_pin: None,
        allow_fallback: None,
        in_cooldown: Some(false),
        status: Some(RouteHealthStatus::Healthy),
        eligible: true,
        health_cost: -200,
        pin_bonus: 0,
        reason: "healthy",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(false),
        matches_pin: None,
        allow_fallback: None,
        in_cooldown: Some(false),
        status: Some(RouteHealthStatus::Unknown),
        eligible: true,
        health_cost: 10,
        pin_bonus: 0,
        reason: "unknown_unprobed",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(false),
        matches_pin: None,
        allow_fallback: None,
        in_cooldown: Some(false),
        status: Some(RouteHealthStatus::Probing),
        eligible: true,
        health_cost: 20,
        pin_bonus: 0,
        reason: "probing",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(false),
        matches_pin: None,
        allow_fallback: None,
        in_cooldown: Some(false),
        status: Some(RouteHealthStatus::Degraded),
        eligible: true,
        health_cost: 250,
        pin_bonus: 0,
        reason: "degraded",
    },
    RouteAdmissionRule {
        is_udp_disabled: Some(false),
        is_manual_mode: Some(false),
        matches_pin: None,
        allow_fallback: None,
        in_cooldown: Some(false),
        status: Some(RouteHealthStatus::Failed),
        eligible: true,
        health_cost: 500,
        pin_bonus: 0,
        reason: "failed_cooldown_expired_retry",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteUpgradeDecision {
    Upgrade,
    KeepCurrent,
}

#[derive(Debug, Clone, Copy)]
pub struct RouteUpgradeRule {
    pub is_auto_mode: bool,
    pub probed_rank_higher: Option<bool>,
    pub probed_ok: Option<bool>,
    pub decision: RouteUpgradeDecision,
}

// @table:decisions object=RouteUpgradePolicy module=connection_route_fsm_op
pub const ROUTE_UPGRADE_POLICY_TABLE: &[RouteUpgradeRule] = &[
    RouteUpgradeRule {
        is_auto_mode: false,
        probed_rank_higher: None,
        probed_ok: None,
        decision: RouteUpgradeDecision::KeepCurrent,
    },
    RouteUpgradeRule {
        is_auto_mode: true,
        probed_rank_higher: Some(true),
        probed_ok: Some(true),
        decision: RouteUpgradeDecision::Upgrade,
    },
    RouteUpgradeRule {
        is_auto_mode: true,
        probed_rank_higher: Some(true),
        probed_ok: Some(false),
        decision: RouteUpgradeDecision::KeepCurrent,
    },
    RouteUpgradeRule {
        is_auto_mode: true,
        probed_rank_higher: Some(false),
        probed_ok: None,
        decision: RouteUpgradeDecision::KeepCurrent,
    },
];

pub fn evaluate_route_upgrade_policy(
    mode: RouteSelectionMode,
    probed_rank_higher: bool,
    probed_ok: bool,
) -> Result<RouteUpgradeDecision, String> {
    let is_auto = mode == RouteSelectionMode::Auto;
    let rule = appsdk_table_engine::find_rule(ROUTE_UPGRADE_POLICY_TABLE, |r| {
        r.is_auto_mode == is_auto
            && r.probed_rank_higher.is_none_or(|v| v == probed_rank_higher)
            && r.probed_ok.is_none_or(|v| v == probed_ok)
    })
    .map_err(|c| format!("ROUTE_UPGRADE_POLICY_TABLE conflict: {c}"))?
    .ok_or_else(|| "ROUTE_UPGRADE_POLICY_TABLE matched no rule".to_string())?;
    Ok(rule.decision)
}

pub fn normalize_route_priority(input: &[TransportRouteKind]) -> Vec<TransportRouteKind> {
    let mut out = Vec::with_capacity(DEFAULT_ROUTE_PRIORITY_TABLE.len());
    for &kind in input {
        if !out.contains(&kind) {
            out.push(kind);
        }
    }
    for &kind in DEFAULT_ROUTE_PRIORITY_TABLE {
        if !out.contains(&kind) {
            out.push(kind);
        }
    }
    out
}

pub fn is_tailscale_cgnat_ipv4(ip: [u8; 4]) -> bool {
    ip[0] == 100 && (64..=127).contains(&ip[1])
}

pub fn is_private_lan_ipv4(ip: [u8; 4]) -> bool {
    ip[0] == 10
        || (ip[0] == 172 && (16..=31).contains(&ip[1]))
        || (ip[0] == 192 && ip[1] == 168)
        || ip[0] == 127
}

fn parse_ipv4_octets(host: &str) -> Option<[u8; 4]> {
    let mut iter = host.split('.');
    let a = iter.next()?.parse::<u8>().ok()?;
    let b = iter.next()?.parse::<u8>().ok()?;
    let c = iter.next()?.parse::<u8>().ok()?;
    let d = iter.next()?.parse::<u8>().ok()?;
    if iter.next().is_some() {
        return None;
    }
    Some([a, b, c, d])
}

fn extract_host_from_url_like(raw: &str) -> &str {
    let trimmed = raw.trim();
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme);
    if authority.starts_with('[') {
        authority
    } else {
        authority.split(':').next().unwrap_or(authority)
    }
}

pub fn classify_host_route_kind(raw: &str) -> Option<TransportRouteKind> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("udp://") {
        return Some(TransportRouteKind::UdpPunch);
    }
    if lower.starts_with("zterm-relay://") {
        return Some(TransportRouteKind::Relay);
    }
    let host = extract_host_from_url_like(trimmed);
    if host.eq_ignore_ascii_case("localhost") {
        return Some(TransportRouteKind::Lan);
    }
    if let Some(ip) = parse_ipv4_octets(host) {
        if is_tailscale_cgnat_ipv4(ip) {
            return Some(TransportRouteKind::Tailscale);
        }
        if is_private_lan_ipv4(ip) {
            return Some(TransportRouteKind::Lan);
        }
    }
    None
}

pub fn plan_node_routes(
    node_id: &str,
    policy: &ConnectionRoutePolicyConfig,
    discovered: &[PeerRouteCandidate],
    health_map: &BTreeMap<TransportRouteKind, RouteHealthRecord>,
    now_ms: u64,
) -> Result<NodeRoutePlan, String> {
    let node_ov = policy.nodes.get(node_id);
    let effective_mode = node_ov
        .and_then(|o| o.mode)
        .unwrap_or(policy.default_mode);
    let pinned_transport = if effective_mode == RouteSelectionMode::Manual {
        node_ov
            .and_then(|o| o.pinned_transport)
            .or(policy.manual_transport)
    } else {
        None
    };
    let allow_fallback = node_ov
        .and_then(|o| o.allow_fallback)
        .unwrap_or(policy.allow_manual_fallback);
    let priority = normalize_route_priority(
        node_ov
            .and_then(|o| o.custom_priority.as_deref())
            .unwrap_or(&policy.default_priority),
    );

    let mut merged: Vec<PeerRouteCandidate> = Vec::new();
    let mut push_unique = |cand: PeerRouteCandidate| {
        let ep = cand.endpoint.trim().trim_end_matches('/');
        if ep.is_empty() {
            return;
        }
        let exists = merged
            .iter()
            .any(|c| c.kind == cand.kind && c.endpoint.trim_end_matches('/') == ep);
        if !exists {
            merged.push(PeerRouteCandidate {
                kind: cand.kind,
                endpoint: ep.to_string(),
                source: cand.source,
            });
        }
    };

    let mut manual_override_kinds: Vec<TransportRouteKind> = Vec::new();
    if let Some(ov) = node_ov {
        if let Some(ref url) = ov.lan_url {
            if !url.trim().is_empty() {
                manual_override_kinds.push(TransportRouteKind::Lan);
            }
            push_unique(PeerRouteCandidate {
                kind: TransportRouteKind::Lan,
                endpoint: url.clone(),
                source: "manual".into(),
            });
        }
        if let Some(ref url) = ov.tailscale_url {
            if !url.trim().is_empty() {
                manual_override_kinds.push(TransportRouteKind::Tailscale);
            }
            push_unique(PeerRouteCandidate {
                kind: TransportRouteKind::Tailscale,
                endpoint: url.clone(),
                source: "manual".into(),
            });
        }
        if let Some(ref ep) = ov.udp_endpoint {
            if !ep.trim().is_empty() {
                manual_override_kinds.push(TransportRouteKind::UdpPunch);
            }
            push_unique(PeerRouteCandidate {
                kind: TransportRouteKind::UdpPunch,
                endpoint: ep.clone(),
                source: "manual".into(),
            });
        }
    }
    for cand in discovered {
        if manual_override_kinds.contains(&cand.kind) {
            continue;
        }
        push_unique(cand.clone());
    }

    let is_manual_with_pin = effective_mode == RouteSelectionMode::Manual && pinned_transport.is_some();
    let mut planned = Vec::with_capacity(merged.len());

    for cand in merged {
        let mut health = health_map.get(&cand.kind).cloned().unwrap_or_default();
        let in_cooldown = health.cooldown_until_ms.is_some_and(|until| now_ms < until);
        if !in_cooldown && health.cooldown_until_ms.is_some() {
            health = apply_route_health_event(&health, RouteHealthOp::CooldownExpired, now_ms, None, None);
        }
        let is_udp_disabled = cand.kind == TransportRouteKind::UdpPunch && !policy.udp_punch_enabled;
        let matches_pin = pinned_transport == Some(cand.kind);

        let rule = appsdk_table_engine::find_rule(ROUTE_CANDIDATE_ADMISSION_TABLE, |r| {
            r.is_udp_disabled.is_none_or(|v| v == is_udp_disabled)
                && r.is_manual_mode.is_none_or(|v| v == is_manual_with_pin)
                && r.matches_pin.is_none_or(|v| v == matches_pin)
                && r.allow_fallback.is_none_or(|v| v == allow_fallback)
                && r.in_cooldown.is_none_or(|v| v == in_cooldown)
                && r.status.is_none_or(|v| v == health.status)
        })
        .map_err(|c| format!("ROUTE_CANDIDATE_ADMISSION_TABLE conflict: {c}"))?
        .ok_or_else(|| "ROUTE_CANDIDATE_ADMISSION_TABLE matched no rule".to_string())?;

        let tier_idx = priority
            .iter()
            .position(|k| *k == cand.kind)
            .unwrap_or(priority.len()) as i32;
        let tier_cost = tier_idx * 1_000;
        let rtt_bonus = health
            .rtt_ms
            .map(|r| (r.min(500) / 5) as i32)
            .unwrap_or(0);
        let total_cost = rule.pin_bonus + tier_cost + rule.health_cost + rtt_bonus;

        let mut reasons = vec![
            format!("mode={}", effective_mode.as_wire_header()),
            format!("tier={tier_idx}"),
            format!("policy={}", rule.reason),
        ];
        if let Some(rtt) = health.rtt_ms {
            reasons.push(format!("rtt={rtt}ms"));
        }
        if cand.source == "manual" {
            reasons.push("source=manual".into());
        }

        planned.push(PlannedRouteEntry {
            kind: cand.kind,
            endpoint: cand.endpoint,
            source: cand.source,
            eligible: rule.eligible,
            tier_cost,
            health_cost: rule.health_cost,
            total_cost,
            health,
            reasons,
        });
    }

    planned.sort_by(|a, b| {
        b.eligible
            .cmp(&a.eligible)
            .then_with(|| a.total_cost.cmp(&b.total_cost))
            .then_with(|| a.endpoint.cmp(&b.endpoint))
    });

    let selected = planned.iter().find(|p| p.eligible).cloned();
    Ok(NodeRoutePlan {
        node_id: node_id.to_string(),
        effective_mode,
        pinned_transport,
        allow_fallback,
        selected,
        ordered_candidates: planned,
    })
}

/// Pure RFC 5389 STUN Binding Request builder (zero IO).
pub fn build_stun_binding_request(txn_id: [u8; 12]) -> [u8; 20] {
    let mut req = [0u8; 20];
    req[0] = 0x00;
    req[1] = 0x01; // Binding Request
    req[4..8].copy_from_slice(&[0x21, 0x12, 0xA4, 0x42]); // Magic Cookie
    req[8..20].copy_from_slice(&txn_id);
    req
}

/// Pure RFC 5389 STUN Binding Success Response parser returning `(ipv4_octets, port)`.
pub fn parse_stun_xor_mapped_ipv4(packet: &[u8], txn_id: &[u8; 12]) -> Option<([u8; 4], u16)> {
    if packet.len() < 20 {
        return None;
    }
    if packet[0] != 0x01 || packet[1] != 0x01 {
        return None;
    }
    if packet[4..8] != [0x21, 0x12, 0xA4, 0x42] || &packet[8..20] != txn_id {
        return None;
    }
    let msg_len = u16::from_be_bytes([packet[2], packet[3]]) as usize;
    let end = (20 + msg_len).min(packet.len());
    let mut pos = 20;
    while pos + 4 <= end {
        let attr_type = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
        let attr_len = u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]) as usize;
        pos += 4;
        if pos + attr_len > end {
            break;
        }
        if attr_type == 0x0020 && attr_len >= 8 && packet[pos + 1] == 0x01 {
            let port = u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]) ^ 0x2112;
            let ip = [
                packet[pos + 4] ^ 0x21,
                packet[pos + 5] ^ 0x12,
                packet[pos + 6] ^ 0xA4,
                packet[pos + 7] ^ 0x42,
            ];
            return Some((ip, port));
        }
        if attr_type == 0x0001 && attr_len >= 8 && packet[pos + 1] == 0x01 {
            let port = u16::from_be_bytes([packet[pos + 2], packet[pos + 3]]);
            let ip = [packet[pos + 4], packet[pos + 5], packet[pos + 6], packet[pos + 7]];
            return Some((ip, port));
        }
        pos += (attr_len + 3) & !3;
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdpPunchOffer {
    pub session_id: String,
    pub key_hex: String,
    pub from_node_id: String,
    pub candidates: Vec<String>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdpPunchAnswer {
    pub session_id: String,
    pub from_node_id: String,
    pub candidates: Vec<String>,
    pub created_at_ms: u64,
}

mod b64_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn serialize<S: Serializer>(bytes: &[u8], ser: S) -> Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0];
            let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        ser.serialize_str(&out)
    }

    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(de)?;
        let raw = s.as_bytes();
        if raw.len() % 4 != 0 {
            return Err(serde::de::Error::custom("invalid base64 length"));
        }
        let mut out = Vec::with_capacity((raw.len() / 4) * 3);
        for chunk in raw.chunks_exact(4) {
            let a = val(chunk[0]).ok_or_else(|| serde::de::Error::custom("invalid base64 char"))?;
            let b = val(chunk[1]).ok_or_else(|| serde::de::Error::custom("invalid base64 char"))?;
            out.push((a << 2) | (b >> 4));
            if chunk[2] != b'=' {
                let c = val(chunk[2]).ok_or_else(|| serde::de::Error::custom("invalid base64 char"))?;
                out.push((b << 4) | (c >> 2));
                if chunk[3] != b'=' {
                    let d = val(chunk[3]).ok_or_else(|| serde::de::Error::custom("invalid base64 char"))?;
                    out.push((c << 6) | d);
                }
            }
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UdpPunchControlMsg {
    PunchSyn {
        session_id: String,
        sent_at_ms: u64,
    },
    PunchAck {
        session_id: String,
        echo_sent_at_ms: u64,
    },
    Keepalive {
        seq: u64,
        sent_at_ms: u64,
        is_reply: bool,
    },
    HttpReqChunk {
        request_id: String,
        chunk_index: u32,
        total_chunks: u32,
        #[serde(with = "b64_bytes")]
        data: Vec<u8>,
    },
    HttpRespChunk {
        request_id: String,
        chunk_index: u32,
        total_chunks: u32,
        #[serde(with = "b64_bytes")]
        data: Vec<u8>,
    },
    ChunkAck {
        request_id: String,
        is_response: bool,
        chunk_index: u32,
    },
}

pub fn split_udp_chunks(payload: &[u8], max_chunk_bytes: usize) -> Vec<Vec<u8>> {
    let chunk_size = max_chunk_bytes.max(64);
    if payload.is_empty() {
        return vec![Vec::new()];
    }
    parse_gate::split_chunks(payload, chunk_size)
        .map(|chunks| chunks.into_iter().map(|chunk| chunk.to_vec()).collect())
        .unwrap_or_default()
}

pub fn reassemble_udp_chunks(chunks: &[Option<Vec<u8>>]) -> Option<Vec<u8>> {
    if chunks.is_empty() {
        return None;
    }
    parse_gate::reassemble_chunks(chunks).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_mode_prefers_lan_tailscale_udp_relay_and_fails_over_on_cooldown() {
        let policy = ConnectionRoutePolicyConfig::default();
        let candidates = vec![
            PeerRouteCandidate { kind: TransportRouteKind::Relay, endpoint: "zterm-relay://peer-1".into(), source: "zterm".into() },
            PeerRouteCandidate { kind: TransportRouteKind::UdpPunch, endpoint: "udp://peer-1".into(), source: "stun".into() },
            PeerRouteCandidate { kind: TransportRouteKind::Tailscale, endpoint: "http://100.66.1.82:10086".into(), source: "discovered".into() },
            PeerRouteCandidate { kind: TransportRouteKind::Lan, endpoint: "http://192.168.0.10:10086".into(), source: "discovered".into() },
        ];

        let plan = plan_node_routes("peer-1", &policy, &candidates, &BTreeMap::new(), 1_000).unwrap();
        assert_eq!(plan.selected.as_ref().unwrap().kind, TransportRouteKind::Lan);
        let order: Vec<_> = plan.ordered_candidates.iter().map(|c| c.kind).collect();
        assert_eq!(order, vec![
            TransportRouteKind::Lan,
            TransportRouteKind::Tailscale,
            TransportRouteKind::UdpPunch,
            TransportRouteKind::Relay,
        ]);

        // Fail LAN -> cooldown active -> auto selects Tailscale.
        let mut health = BTreeMap::new();
        health.insert(
            TransportRouteKind::Lan,
            apply_route_health_event(&RouteHealthRecord::default(), RouteHealthOp::RequestFailed, 1_000, None, Some("timeout")),
        );
        let plan_ts = plan_node_routes("peer-1", &policy, &candidates, &health, 2_000).unwrap();
        assert_eq!(plan_ts.selected.as_ref().unwrap().kind, TransportRouteKind::Tailscale);

        // Fail Tailscale -> auto selects UDP Punch.
        health.insert(
            TransportRouteKind::Tailscale,
            apply_route_health_event(&RouteHealthRecord::default(), RouteHealthOp::RequestFailed, 1_000, None, Some("refused")),
        );
        let plan_udp = plan_node_routes("peer-1", &policy, &candidates, &health, 2_000).unwrap();
        assert_eq!(plan_udp.selected.as_ref().unwrap().kind, TransportRouteKind::UdpPunch);

        // Fail UDP Punch -> auto selects Relay.
        health.insert(
            TransportRouteKind::UdpPunch,
            apply_route_health_event(&RouteHealthRecord::default(), RouteHealthOp::RequestFailed, 1_000, None, Some("symmetric nat")),
        );
        let plan_relay = plan_node_routes("peer-1", &policy, &candidates, &health, 2_000).unwrap();
        assert_eq!(plan_relay.selected.as_ref().unwrap().kind, TransportRouteKind::Relay);

        // After cooldown expires (10s for 1 failure), LAN becomes eligible and wins again.
        let plan_recovered = plan_node_routes("peer-1", &policy, &candidates, &health, 12_000).unwrap();
        assert_eq!(plan_recovered.selected.as_ref().unwrap().kind, TransportRouteKind::Lan);
    }

    #[test]
    fn manual_pin_fails_closed_without_fallback_and_respects_allow_fallback() {
        let candidates = vec![
            PeerRouteCandidate { kind: TransportRouteKind::Lan, endpoint: "http://192.168.0.10:10086".into(), source: "discovered".into() },
            PeerRouteCandidate { kind: TransportRouteKind::Tailscale, endpoint: "http://100.66.1.82:10086".into(), source: "discovered".into() },
            PeerRouteCandidate { kind: TransportRouteKind::Relay, endpoint: "zterm-relay://peer-1".into(), source: "zterm".into() },
        ];
        let mut policy = ConnectionRoutePolicyConfig::default();
        policy.nodes.insert(
            "peer-1".into(),
            NodeRouteOverride {
                mode: Some(RouteSelectionMode::Manual),
                pinned_transport: Some(TransportRouteKind::Tailscale),
                allow_fallback: Some(false),
                ..Default::default()
            },
        );
        let plan_strict = plan_node_routes("peer-1", &policy, &candidates, &BTreeMap::new(), 1_000).unwrap();
        assert_eq!(plan_strict.selected.as_ref().unwrap().kind, TransportRouteKind::Tailscale);
        let eligible_strict: Vec<_> = plan_strict.ordered_candidates.iter().filter(|c| c.eligible).map(|c| c.kind).collect();
        assert_eq!(eligible_strict, vec![TransportRouteKind::Tailscale]);

        policy.nodes.get_mut("peer-1").unwrap().allow_fallback = Some(true);
        let plan_fb = plan_node_routes("peer-1", &policy, &candidates, &BTreeMap::new(), 1_000).unwrap();
        let eligible_fb: Vec<_> = plan_fb.ordered_candidates.iter().filter(|c| c.eligible).map(|c| c.kind).collect();
        assert_eq!(eligible_fb[0], TransportRouteKind::Tailscale);
        assert!(eligible_fb.contains(&TransportRouteKind::Lan));
        assert!(eligible_fb.contains(&TransportRouteKind::Relay));
    }

    #[test]
    fn stun_xor_mapped_ipv4_round_trip_and_chunking_work() {
        let txn = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let req = build_stun_binding_request(txn);
        assert_eq!(&req[4..8], &[0x21, 0x12, 0xA4, 0x42]);
        assert_eq!(&req[8..20], &txn);

        let mut resp = vec![0u8; 32];
        resp[0] = 0x01;
        resp[1] = 0x01;
        resp[2..4].copy_from_slice(&12u16.to_be_bytes());
        resp[4..8].copy_from_slice(&[0x21, 0x12, 0xA4, 0x42]);
        resp[8..20].copy_from_slice(&txn);
        // XOR-MAPPED-ADDRESS (0x0020), len 8
        resp[20..22].copy_from_slice(&0x0020u16.to_be_bytes());
        resp[22..24].copy_from_slice(&8u16.to_be_bytes());
        resp[25] = 0x01; // IPv4
        let port: u16 = 45678 ^ 0x2112;
        resp[26..28].copy_from_slice(&port.to_be_bytes());
        resp[28] = 203 ^ 0x21;
        resp[29] = 0 ^ 0x12;
        resp[30] = 113 ^ 0xA4;
        resp[31] = 42 ^ 0x42;
        assert_eq!(parse_stun_xor_mapped_ipv4(&resp, &txn), Some(([203, 0, 113, 42], 45678)));

        let data = vec![0xABu8; 3_000];
        let chunks = split_udp_chunks(&data, 1_100);
        assert_eq!(chunks.len(), 3);
        let opt_chunks: Vec<Option<Vec<u8>>> = chunks.into_iter().map(Some).collect();
        assert_eq!(reassemble_udp_chunks(&opt_chunks).unwrap(), data);
    }

    #[test]
    fn route_upgrade_policy_only_upgrades_in_auto_mode() {
        assert_eq!(
            evaluate_route_upgrade_policy(RouteSelectionMode::Auto, true, true).unwrap(),
            RouteUpgradeDecision::Upgrade
        );
        assert_eq!(
            evaluate_route_upgrade_policy(RouteSelectionMode::Auto, true, false).unwrap(),
            RouteUpgradeDecision::KeepCurrent
        );
        assert_eq!(
            evaluate_route_upgrade_policy(RouteSelectionMode::Manual, true, true).unwrap(),
            RouteUpgradeDecision::KeepCurrent
        );
    }
}
