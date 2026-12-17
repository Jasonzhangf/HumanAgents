use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::query::is_overseas_domain;

pub const SEARCH_ROUTES_MEMORY_FILE: &str = "search-routes.json";
pub const MAX_VERIFIED_DOMAINS_PER_VPS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteRouteMemory {
    pub domain: String,
    pub requires_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_route: Option<String>,
    pub local_success_count: u64,
    pub local_fail_count: u64,
    pub remote_success_count: u64,
    pub last_success_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteVpsMemory {
    pub device_id: String,
    pub device_name: String,
    pub overseas_capable: bool,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub verified_domains: Vec<String>,
    pub success_count: u64,
    pub fail_count: u64,
    pub last_verified_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRouteMemory {
    pub schema_version: u32,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub sites: BTreeMap<String, SiteRouteMemory>,
    #[serde(default)]
    pub vps_nodes: BTreeMap<String, RemoteVpsMemory>,
}

impl SearchRouteMemory {
    pub fn new(now_ms: u64) -> Self {
        Self {
            schema_version: 1,
            updated_at_ms: now_ms,
            sites: BTreeMap::new(),
            vps_nodes: BTreeMap::new(),
        }
    }
}

pub fn search_route_memory_path(data_root: &Path) -> PathBuf {
    data_root.join("memory").join(SEARCH_ROUTES_MEMORY_FILE)
}

pub fn load_search_route_memory(data_root: &Path) -> SearchRouteMemory {
    let path = search_route_memory_path(data_root);
    let Ok(raw) = fs::read_to_string(&path) else {
        return SearchRouteMemory::new(0);
    };
    serde_json::from_str::<SearchRouteMemory>(&raw).unwrap_or_else(|_| SearchRouteMemory::new(0))
}

pub fn save_search_route_memory(
    data_root: &Path,
    mem: &SearchRouteMemory,
) -> Result<PathBuf, String> {
    let path = search_route_memory_path(data_root);
    let body = serde_json::to_string_pretty(mem)
        .map_err(|e| format!("failed to serialize search route memory: {e}"))?;
    ha_types::atomic_write_str(&path, &body)
        .map_err(|e| format!("failed to commit search route memory: {e}"))?;
    Ok(path)
}

pub fn record_local_success(
    mem: &mut SearchRouteMemory,
    domain: &str,
    route_kind: &str,
    now_ms: u64,
) {
    let key = domain.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    mem.schema_version = 1;
    mem.updated_at_ms = now_ms;
    let entry = mem
        .sites
        .entry(key.clone())
        .or_insert_with(|| SiteRouteMemory {
            domain: key,
            requires_remote: false,
            preferred_device: None,
            last_route: None,
            local_success_count: 0,
            local_fail_count: 0,
            remote_success_count: 0,
            last_success_ms: 0,
            last_error: None,
        });
    entry.local_success_count += 1;
    entry.last_route = Some(route_kind.to_string());
    entry.last_success_ms = now_ms;
    entry.last_error = None;
    if entry.local_success_count >= 2 && entry.remote_success_count == 0 {
        entry.requires_remote = false;
    }
}

pub fn record_local_network_failure(
    mem: &mut SearchRouteMemory,
    domain: &str,
    reason: &str,
    now_ms: u64,
) {
    let key = domain.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    mem.schema_version = 1;
    mem.updated_at_ms = now_ms;
    let entry = mem
        .sites
        .entry(key.clone())
        .or_insert_with(|| SiteRouteMemory {
            domain: key,
            requires_remote: false,
            preferred_device: None,
            last_route: None,
            local_success_count: 0,
            local_fail_count: 0,
            remote_success_count: 0,
            last_success_ms: 0,
            last_error: None,
        });
    entry.local_fail_count += 1;
    entry.last_error = Some(reason.chars().take(240).collect());
}

pub fn record_remote_success(
    mem: &mut SearchRouteMemory,
    domain: &str,
    device_id: &str,
    device_name: &str,
    route_kind: &str,
    local_failed_first: bool,
    now_ms: u64,
) {
    let dkey = domain.trim().to_ascii_lowercase();
    let vkey = device_id.trim().to_string();
    if dkey.is_empty() || vkey.is_empty() {
        return;
    }
    mem.schema_version = 1;
    mem.updated_at_ms = now_ms;

    let site = mem
        .sites
        .entry(dkey.clone())
        .or_insert_with(|| SiteRouteMemory {
            domain: dkey.clone(),
            requires_remote: local_failed_first || is_overseas_domain(&dkey),
            preferred_device: Some(vkey.clone()),
            last_route: None,
            local_success_count: 0,
            local_fail_count: 0,
            remote_success_count: 0,
            last_success_ms: 0,
            last_error: None,
        });
    site.remote_success_count += 1;
    site.preferred_device = Some(vkey.clone());
    site.last_route = Some(format!("{route_kind}:{vkey}"));
    site.last_success_ms = now_ms;
    site.last_error = None;
    if local_failed_first || is_overseas_domain(&dkey) {
        site.requires_remote = true;
    }

    let vps = mem
        .vps_nodes
        .entry(vkey.clone())
        .or_insert_with(|| RemoteVpsMemory {
            device_id: vkey,
            device_name: if device_name.trim().is_empty() {
                device_id.trim().to_string()
            } else {
                device_name.trim().to_string()
            },
            overseas_capable: false,
            capabilities: Vec::new(),
            verified_domains: Vec::new(),
            success_count: 0,
            fail_count: 0,
            last_verified_ms: 0,
            last_error: None,
        });
    if !device_name.trim().is_empty() {
        vps.device_name = device_name.trim().to_string();
    }
    if local_failed_first || is_overseas_domain(&dkey) {
        vps.overseas_capable = true;
    }
    if !vps.capabilities.iter().any(|c| c == route_kind) {
        vps.capabilities.push(route_kind.to_string());
    }
    if !vps.verified_domains.iter().any(|d| d == &dkey) {
        if vps.verified_domains.len() >= MAX_VERIFIED_DOMAINS_PER_VPS {
            vps.verified_domains.remove(0);
        }
        vps.verified_domains.push(dkey);
    }
    vps.success_count += 1;
    vps.last_verified_ms = now_ms;
    vps.last_error = None;
}

pub fn record_remote_failure(
    mem: &mut SearchRouteMemory,
    device_id: &str,
    device_name: &str,
    reason: &str,
    now_ms: u64,
) {
    let vkey = device_id.trim().to_string();
    if vkey.is_empty() {
        return;
    }
    mem.schema_version = 1;
    mem.updated_at_ms = now_ms;
    let vps = mem
        .vps_nodes
        .entry(vkey.clone())
        .or_insert_with(|| RemoteVpsMemory {
            device_id: vkey,
            device_name: if device_name.trim().is_empty() {
                device_id.trim().to_string()
            } else {
                device_name.trim().to_string()
            },
            overseas_capable: false,
            capabilities: Vec::new(),
            verified_domains: Vec::new(),
            success_count: 0,
            fail_count: 0,
            last_verified_ms: 0,
            last_error: None,
        });
    vps.fail_count += 1;
    vps.last_error = Some(reason.chars().take(240).collect());
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineRemoteNode {
    pub device_id: String,
    pub device_name: String,
    pub has_browser_bridge: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutionRoute {
    Local,
    Remote {
        device_id: String,
        device_name: String,
        has_browser_bridge: bool,
        reason: String,
    },
}

fn remote_vps_priority_score(
    node: &OnlineRemoteNode,
    preferred_device: Option<&str>,
    mem: &SearchRouteMemory,
) -> i64 {
    let mut score: i64 = 0;
    if preferred_device == Some(node.device_id.as_str()) {
        score += 10_000;
    }
    if let Some(v) = mem.vps_nodes.get(&node.device_id) {
        if v.overseas_capable {
            score += 5_000;
        }
        score += (v.success_count.min(500) as i64) * 10;
        score -= (v.fail_count.min(100) as i64) * 5;
    }
    if node.has_browser_bridge {
        score += 500;
    }
    let lower = format!(
        "{} {}",
        node.device_id.to_ascii_lowercase(),
        node.device_name.to_ascii_lowercase()
    );
    if lower.contains("wrt") || lower.contains("router") {
        score -= 500;
    } else if lower.contains("vps") {
        score += 400;
    } else if lower.contains("hk")
        || lower.contains("us")
        || lower.contains("sg")
        || lower.contains("jp")
        || lower.contains("overseas")
    {
        score += 200;
    }
    score
}

/// Computes deterministic ordered execution routes (local vs remote VPS) for a domain
/// using persisted `SearchRouteMemory` and currently online ZTerm remote nodes.
pub fn plan_execution_routes(
    domain: &str,
    mem: &SearchRouteMemory,
    online_remote_nodes: &[OnlineRemoteNode],
    force_remote_device: Option<&str>,
) -> Vec<ExecutionRoute> {
    let dkey = domain.trim().to_ascii_lowercase();
    let site = mem.sites.get(&dkey);

    if let Some(forced) = force_remote_device.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(node) = online_remote_nodes
            .iter()
            .find(|n| n.device_id == forced || n.device_name == forced)
        {
            return vec![ExecutionRoute::Remote {
                device_id: node.device_id.clone(),
                device_name: node.device_name.clone(),
                has_browser_bridge: node.has_browser_bridge,
                reason: "explicit_remote_device".into(),
            }];
        }
        return vec![ExecutionRoute::Remote {
            device_id: forced.to_string(),
            device_name: forced.to_string(),
            has_browser_bridge: false,
            reason: "explicit_remote_device".into(),
        }];
    }

    let preferred_device = site.and_then(|s| s.preferred_device.as_deref());
    let mut ranked: Vec<&OnlineRemoteNode> = online_remote_nodes.iter().collect();
    ranked.sort_by(|a, b| {
        let sa = remote_vps_priority_score(a, preferred_device, mem);
        let sb = remote_vps_priority_score(b, preferred_device, mem);
        sb.cmp(&sa).then_with(|| a.device_id.cmp(&b.device_id))
    });

    let remote_first = site.map(|s| s.requires_remote).unwrap_or(false)
        && ranked.iter().any(|n| {
            preferred_device == Some(n.device_id.as_str())
                || mem
                    .vps_nodes
                    .get(&n.device_id)
                    .map(|v| v.overseas_capable)
                    .unwrap_or(false)
        });

    let mut routes = Vec::with_capacity(ranked.len() + 1);
    if !remote_first {
        routes.push(ExecutionRoute::Local);
    }
    for node in ranked {
        let reason = if preferred_device == Some(node.device_id.as_str()) {
            "memory_preferred_site_vps"
        } else if mem
            .vps_nodes
            .get(&node.device_id)
            .map(|v| v.overseas_capable)
            .unwrap_or(false)
        {
            "memory_verified_overseas_vps"
        } else if node.has_browser_bridge {
            "online_browser_bridge_node"
        } else {
            "online_zterm_node"
        };
        routes.push(ExecutionRoute::Remote {
            device_id: node.device_id.clone(),
            device_name: node.device_name.clone(),
            has_browser_bridge: node.has_browser_bridge,
            reason: reason.into(),
        });
    }
    if remote_first {
        routes.push(ExecutionRoute::Local);
    }
    routes
}

// ---------------------------------------------------------------------------
// Declarative Local Fallback Chain, Remote Retry Budget, & Content Length Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalFallbackMode {
    Search,
    FetchTier2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalFallbackKind {
    EgoBrowser,
    SystemChrome,
    HttpReader,
    DirectHttp,
}

impl LocalFallbackKind {
    pub const fn route_kind(self) -> &'static str {
        match self {
            Self::EgoBrowser => "local_ego_browser",
            Self::SystemChrome => "local_system_chrome",
            Self::HttpReader => "local_http_reader",
            Self::DirectHttp => "local_direct_http",
        }
    }

    pub const fn err_prefix(self) -> &'static str {
        match self {
            Self::EgoBrowser => "ego",
            Self::SystemChrome => "chrome",
            Self::HttpReader => "reader",
            Self::DirectHttp => "direct",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalFallbackChainRow {
    pub mode: LocalFallbackMode,
    pub priority: u8,
    pub kind: LocalFallbackKind,
    pub requires_ego: bool,
    pub requires_system_chrome: bool,
}

// @table:policies module=web_search_op object=LocalFallbackChain
pub const LOCAL_FALLBACK_CHAIN_TABLE: &[LocalFallbackChainRow] = &[
    LocalFallbackChainRow {
        mode: LocalFallbackMode::Search,
        priority: 1,
        kind: LocalFallbackKind::EgoBrowser,
        requires_ego: true,
        requires_system_chrome: false,
    },
    LocalFallbackChainRow {
        mode: LocalFallbackMode::Search,
        priority: 2,
        kind: LocalFallbackKind::SystemChrome,
        requires_ego: false,
        requires_system_chrome: true,
    },
    LocalFallbackChainRow {
        mode: LocalFallbackMode::Search,
        priority: 3,
        kind: LocalFallbackKind::HttpReader,
        requires_ego: false,
        requires_system_chrome: false,
    },
    LocalFallbackChainRow {
        mode: LocalFallbackMode::Search,
        priority: 4,
        kind: LocalFallbackKind::DirectHttp,
        requires_ego: false,
        requires_system_chrome: false,
    },
    LocalFallbackChainRow {
        mode: LocalFallbackMode::FetchTier2,
        priority: 1,
        kind: LocalFallbackKind::EgoBrowser,
        requires_ego: true,
        requires_system_chrome: false,
    },
    LocalFallbackChainRow {
        mode: LocalFallbackMode::FetchTier2,
        priority: 2,
        kind: LocalFallbackKind::SystemChrome,
        requires_ego: false,
        requires_system_chrome: true,
    },
    LocalFallbackChainRow {
        mode: LocalFallbackMode::FetchTier2,
        priority: 3,
        kind: LocalFallbackKind::DirectHttp,
        requires_ego: false,
        requires_system_chrome: false,
    },
];

pub fn plan_local_fallback_chain(
    mode: LocalFallbackMode,
    has_ego: bool,
    has_system_chrome: bool,
) -> Vec<LocalFallbackKind> {
    let mut chain = Vec::new();
    for priority in 1..=LOCAL_FALLBACK_CHAIN_TABLE.len() as u8 {
        let Some(row) = appsdk_table_engine::find_rule(LOCAL_FALLBACK_CHAIN_TABLE, |r| {
            r.mode == mode && r.priority == priority
        })
        .expect("LOCAL_FALLBACK_CHAIN_TABLE must have unique (mode, priority)") else {
            break;
        };
        if (!row.requires_ego || has_ego) && (!row.requires_system_chrome || has_system_chrome) {
            chain.push(row.kind);
        }
    }
    chain
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebSearchPolicyThresholdsRow {
    pub policy_id: &'static str,
    pub max_remote_attempts_per_step: usize,
    pub min_http_reader_chars: usize,
    pub min_extracted_page_chars: usize,
}

// @table:policies module=web_search_op object=WebSearchPolicyThresholds
pub const WEB_SEARCH_POLICY_THRESHOLDS_TABLE: &[WebSearchPolicyThresholdsRow] = &[
    WebSearchPolicyThresholdsRow {
        policy_id: "default",
        max_remote_attempts_per_step: 2,
        min_http_reader_chars: 80,
        min_extracted_page_chars: 40,
    },
];

fn default_web_search_thresholds() -> &'static WebSearchPolicyThresholdsRow {
    appsdk_table_engine::find_rule(WEB_SEARCH_POLICY_THRESHOLDS_TABLE, |r| {
        r.policy_id == "default"
    })
    .expect("WEB_SEARCH_POLICY_THRESHOLDS_TABLE must be conflict-free")
    .expect("WEB_SEARCH_POLICY_THRESHOLDS_TABLE must define default row")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteAttemptDecision {
    Attempt,
    SkipBudgetExhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteAttemptDecisionRow {
    pub within_budget: bool,
    pub decision: RemoteAttemptDecision,
}

// @table:policies module=web_search_op object=RemoteAttemptDecision
pub const REMOTE_ATTEMPT_DECISION_TABLE: &[RemoteAttemptDecisionRow] = &[
    RemoteAttemptDecisionRow {
        within_budget: true,
        decision: RemoteAttemptDecision::Attempt,
    },
    RemoteAttemptDecisionRow {
        within_budget: false,
        decision: RemoteAttemptDecision::SkipBudgetExhausted,
    },
];

pub fn decide_remote_route_attempt(remote_tried: usize) -> RemoteAttemptDecision {
    let thresholds = default_web_search_thresholds();
    let within_budget = remote_tried < thresholds.max_remote_attempts_per_step;
    appsdk_table_engine::find_rule(REMOTE_ATTEMPT_DECISION_TABLE, |r| {
        r.within_budget == within_budget
    })
    .expect("REMOTE_ATTEMPT_DECISION_TABLE must be conflict-free")
    .expect("REMOTE_ATTEMPT_DECISION_TABLE must cover both booleans")
    .decision
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebContentKind {
    HttpReader,
    ExtractedPage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebContentLengthVerdict {
    Accept,
    TooShort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebContentLengthRuleRow {
    pub kind: WebContentKind,
    pub meets_min_chars: bool,
    pub verdict: WebContentLengthVerdict,
}

// @table:policies module=web_search_op object=WebContentLengthRule
pub const WEB_CONTENT_LENGTH_RULE_TABLE: &[WebContentLengthRuleRow] = &[
    WebContentLengthRuleRow {
        kind: WebContentKind::HttpReader,
        meets_min_chars: true,
        verdict: WebContentLengthVerdict::Accept,
    },
    WebContentLengthRuleRow {
        kind: WebContentKind::HttpReader,
        meets_min_chars: false,
        verdict: WebContentLengthVerdict::TooShort,
    },
    WebContentLengthRuleRow {
        kind: WebContentKind::ExtractedPage,
        meets_min_chars: true,
        verdict: WebContentLengthVerdict::Accept,
    },
    WebContentLengthRuleRow {
        kind: WebContentKind::ExtractedPage,
        meets_min_chars: false,
        verdict: WebContentLengthVerdict::TooShort,
    },
];

pub fn validate_web_content_length(kind: WebContentKind, text: &str) -> WebContentLengthVerdict {
    let thresholds = default_web_search_thresholds();
    let min_chars = match kind {
        WebContentKind::HttpReader => thresholds.min_http_reader_chars,
        WebContentKind::ExtractedPage => thresholds.min_extracted_page_chars,
    };
    let meets_min_chars = text.trim().chars().count() >= min_chars;
    appsdk_table_engine::find_rule(WEB_CONTENT_LENGTH_RULE_TABLE, |r| {
        r.kind == kind && r.meets_min_chars == meets_min_chars
    })
    .expect("WEB_CONTENT_LENGTH_RULE_TABLE must be conflict-free")
    .expect("WEB_CONTENT_LENGTH_RULE_TABLE must cover all combinations")
    .verdict
}
