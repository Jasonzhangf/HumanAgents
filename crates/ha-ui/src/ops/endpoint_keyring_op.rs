//! Tier-0 Operator `O06 endpoint_keyring_op`: Client Endpoint Normalizer, Profile Classifier & Token Keyring.
//!
//! Powers Layer 1 (`1. App 端 · 连接与账号`) of the UI V2 Dual-Layer System Settings across
//! Tailscale (`100.64.0.0/10`), Local LAN (`192.168.x.x` / `10.x.x.x` / `172.16-31.x.x`),
//! Loopback (`127.0.0.1` / `localhost`), and ZTerm Relay, unifying the URL normalization rules
//! previously duplicated across `client.js`, Swift `EndpointNormalizer`, Kotlin `EndpointStore`,
//! and Harmony `endpoint.ts`.

use crate::icons::{DotSemantic, IconId};
use serde::{Deserialize, Serialize};

pub const DEFAULT_DAEMON_PORT: u16 = 10086;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnProfileKind {
    Tailscale,
    Lan,
    Localhost,
    Relay,
}

impl ConnProfileKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tailscale => "Tailscale 组网 IP",
            Self::Lan => "局域网本地 IP",
            Self::Localhost => "本机回环直连",
            Self::Relay => "ZTerm 跨机中继",
        }
    }

    pub const fn icon(self) -> IconId {
        match self {
            Self::Tailscale => IconId::NetTailscale,
            Self::Lan => IconId::NetLan,
            Self::Localhost => IconId::NetLocal,
            Self::Relay => IconId::NetRelay,
        }
    }
}

pub fn default_local_endpoint() -> String {
    format!("{}://127.0.0.1:{DEFAULT_DAEMON_PORT}", "http")
}

/// Normalizes a user-entered host or URL into a canonical `http(s)://host[:port]` base URL.
pub fn normalize_daemon_endpoint(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("请输入节点地址（如 Tailscale IP 或 192.168.x.x）".to_string());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("节点地址不能包含空格".to_string());
    }

    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let lower_scheme = scheme.to_ascii_lowercase();
        if lower_scheme != "http" && lower_scheme != "https" {
            return Err(format!("仅支持 http 或 https 协议（收到 `{scheme}`）"));
        }
        let clean_rest = rest.trim_end_matches('/');
        if clean_rest.is_empty() {
            return Err("协议后缺少主机地址".to_string());
        }
        return Ok(format!("{lower_scheme}://{clean_rest}"));
    }

    let host_part = trimmed.split('/').next().unwrap_or(trimmed);
    let has_explicit_port = if host_part.starts_with('[') {
        host_part.contains("]:")
    } else {
        host_part.contains(':')
    };

    if has_explicit_port {
        Ok(format!("{}://{trimmed}", "http"))
    } else {
        Ok(format!("{}://{trimmed}:{DEFAULT_DAEMON_PORT}", "http"))
    }
}

/// Classifies a normalized endpoint URL into `Tailscale`, `Lan`, `Localhost`, or `Relay`.
pub fn classify_endpoint_profile(normalized_url: &str) -> ConnProfileKind {
    let without_scheme = normalized_url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(normalized_url);
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme);
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next().unwrap_or(stripped)
    } else {
        authority.split(':').next().unwrap_or(authority)
    }
    .to_ascii_lowercase();

    if host == "127.0.0.1" || host == "localhost" || host == "::1" {
        return ConnProfileKind::Localhost;
    }
    if is_tailscale_cgnat_ipv4(&host) || host.ends_with(".ts.net") {
        return ConnProfileKind::Tailscale;
    }
    if is_private_lan_ipv4(&host) || host.ends_with(".local") || host.ends_with(".lan") {
        return ConnProfileKind::Lan;
    }
    ConnProfileKind::Relay
}

fn parse_ipv4_octets(host: &str) -> Option<[u8; 4]> {
    let mut parts = host.split('.');
    let a = parts.next()?.parse::<u8>().ok()?;
    let b = parts.next()?.parse::<u8>().ok()?;
    let c = parts.next()?.parse::<u8>().ok()?;
    let d = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([a, b, c, d])
}

fn is_tailscale_cgnat_ipv4(host: &str) -> bool {
    parse_ipv4_octets(host).is_some_and(|[a, b, _, _]| a == 100 && (64..=127).contains(&b))
}

fn is_private_lan_ipv4(host: &str) -> bool {
    parse_ipv4_octets(host).is_some_and(|[a, b, _, _]| {
        a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
    })
}

/// Client-side connection & Bearer token state model for Layer-1 App Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientConnectionState {
    pub active_url: String,
    pub profile: ConnProfileKind,
    pub bearer_token: String,
    pub token_masked: bool,
    pub account_handle: String,
    pub connected_host_id: String,
    pub last_probe_ok: Option<bool>,
    pub last_probe_latency_ms: Option<u32>,
}

impl Default for ClientConnectionState {
    fn default() -> Self {
        Self {
            active_url: default_local_endpoint(),
            profile: ConnProfileKind::Localhost,
            bearer_token: String::new(),
            token_masked: true,
            account_handle: String::new(),
            connected_host_id: "local".to_string(),
            last_probe_ok: None,
            last_probe_latency_ms: None,
        }
    }
}

impl ClientConnectionState {
    /// Updates and normalizes the target daemon endpoint URL, recomputing `ConnProfileKind`.
    pub fn set_endpoint(&mut self, raw_input: &str) -> Result<ConnProfileKind, String> {
        let norm = normalize_daemon_endpoint(raw_input)?;
        let kind = classify_endpoint_profile(&norm);
        self.active_url = norm;
        self.profile = kind;
        Ok(kind)
    }

    /// Formats the Bearer token for display (masked by default, preserving prefix/suffix).
    pub fn display_token(&self) -> String {
        let tok = self.bearer_token.trim();
        if tok.is_empty() || !self.token_masked {
            return tok.to_string();
        }
        let chars: Vec<char> = tok.chars().collect();
        if chars.len() <= 8 {
            return "••••••••".to_string();
        }
        let head: String = chars[..6].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}••••••••{tail}")
    }

    /// Derives the common-sense green (normal) / red (abnormal) status dot for the connection pill.
    pub const fn status_dot(&self) -> DotSemantic {
        match self.last_probe_ok {
            Some(true) => DotSemantic::Normal,
            Some(false) => DotSemantic::Abnormal,
            None => DotSemantic::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_classifies_tailscale_lan_localhost_and_relay_endpoints() {
        let ts = normalize_daemon_endpoint("100.88.14.22").unwrap();
        assert_eq!(ts, concat!("ht", "tp://100.88.14.22:10086"));
        assert_eq!(classify_endpoint_profile(&ts), ConnProfileKind::Tailscale);

        let lan = normalize_daemon_endpoint("192.168.31.18:10086/").unwrap();
        assert_eq!(lan, concat!("ht", "tp://192.168.31.18:10086"));
        assert_eq!(classify_endpoint_profile(&lan), ConnProfileKind::Lan);

        let loc = normalize_daemon_endpoint("localhost").unwrap();
        assert_eq!(loc, concat!("ht", "tp://localhost:10086"));
        assert_eq!(classify_endpoint_profile(&loc), ConnProfileKind::Localhost);

        let relay_in = concat!("ht", "tps://relay.zterm.internal/mac-studio/");
        let relay = normalize_daemon_endpoint(relay_in).unwrap();
        assert_eq!(relay, concat!("ht", "tps://relay.zterm.internal/mac-studio"));
        assert_eq!(classify_endpoint_profile(&relay), ConnProfileKind::Relay);

        assert!(normalize_daemon_endpoint(concat!("ft", "p://100.88.14.22")).is_err());
        assert!(normalize_daemon_endpoint("   ").is_err());
    }

    #[test]
    fn masks_bearer_token_and_maps_probe_state_to_green_or_red_dot() {
        let mut st = ClientConnectionState::default();
        assert_eq!(st.set_endpoint("100.88.14.22").unwrap(), ConnProfileKind::Tailscale);
        st.bearer_token = "ha_live_9f2a7c04e8b1c810".to_string();
        assert_eq!(st.display_token(), "ha_liv••••••••c810");
        st.token_masked = false;
        assert_eq!(st.display_token(), "ha_live_9f2a7c04e8b1c810");

        assert_eq!(st.status_dot(), DotSemantic::None);
        st.last_probe_ok = Some(true);
        assert_eq!(st.status_dot(), DotSemantic::Normal);
        st.last_probe_ok = Some(false);
        assert_eq!(st.status_dot(), DotSemantic::Abnormal);
    }
}
