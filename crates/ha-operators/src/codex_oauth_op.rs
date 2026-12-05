use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// OpenAI Codex (ChatGPT Subscription) OAuth constants — aligned with DSH `@earendil-works/pi-ai`.
pub const CODEX_OAUTH_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_OAUTH_AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
pub const CODEX_OAUTH_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const CODEX_OAUTH_REDIRECT_URI: &str = "http://localhost:1455/auth/callback";
pub const CODEX_OAUTH_CALLBACK_PORT: u16 = 1455;
pub const CODEX_OAUTH_SCOPE: &str = "openid profile email offline_access";
pub const CODEX_DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api";
pub const CODEX_JWT_AUTH_CLAIM: &str = "https://api.openai.com/auth";

/// Authoritative OpenAI Codex OAuth model catalog (aligned with DSH `@earendil-works/pi-ai` `openai-codex.json`).
pub const CODEX_CATALOG_MODELS: &[&str] = &[
    "gpt-5.4",
    "gpt-5.4-mini",
    "gpt-5.5",
    "gpt-5.3-codex-spark",
    "gpt-5.6-sol",
    "gpt-5.6-terra",
    "gpt-5.6-luna",
];

/// Stored OAuth credential for a `codex-oauth` provider pool entry (persisted under `~/.humanagent/oauth/<id>.json`).
/// NEVER serialize this struct into public HTTP API responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexOAuthToken {
    pub access_token: String,
    pub refresh_token: String,
    /// Epoch milliseconds when `access_token` expires.
    pub expires_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Safe public projection of OAuth status (contains NO secret tokens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexOAuthStatusView {
    pub authorized: bool,
    pub expired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl CodexOAuthToken {
    pub fn is_expired_at(&self, now_ms: i64, skew_ms: i64) -> bool {
        self.expires_at_ms <= now_ms + skew_ms
    }

    pub fn status_view(&self, now_ms: i64) -> CodexOAuthStatusView {
        CodexOAuthStatusView {
            authorized: !self.access_token.trim().is_empty(),
            expired: self.is_expired_at(now_ms, 60_000),
            account_id: self.account_id.clone(),
            email: self.email.clone(),
            expires_at_ms: Some(self.expires_at_ms),
            source: self.source.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexJwtClaims {
    pub account_id: Option<String>,
    pub exp_ms: Option<i64>,
    pub email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexPkceFlow {
    pub verifier: String,
    pub challenge: String,
    pub state: String,
    pub authorize_url: String,
}

/// Resolves the direct ChatGPT Codex Responses SSE endpoint URL from a configured base URL.
pub fn resolve_codex_responses_url(base_url: &str) -> String {
    let raw = base_url.trim();
    let base = if raw.is_empty() {
        CODEX_DEFAULT_BASE_URL
    } else {
        raw
    };
    let normalized = base.trim_end_matches('/');
    if normalized.ends_with("/codex/responses") {
        normalized.to_string()
    } else if normalized.ends_with("/codex") {
        format!("{normalized}/responses")
    } else {
        format!("{normalized}/codex/responses")
    }
}

/// Pure RFC 4648 base64url encoder (no padding).
pub fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if i + 2 < input.len() {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
        i += 3;
    }
    out
}

/// Pure base64 / base64url decoder (padding optional).
pub fn base64url_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b == b'=' || b.is_ascii_whitespace() {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return Err("invalid base64 character".into()),
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let mut i = 0;
    while i + 1 < vals.len() {
        let a = vals[i];
        let b = vals[i + 1];
        out.push((a << 2) | (b >> 4));
        if i + 2 < vals.len() {
            let c = vals[i + 2];
            out.push((b << 4) | (c >> 2));
            if i + 3 < vals.len() {
                let d = vals[i + 3];
                out.push((c << 6) | d);
            }
        }
        i += 4;
    }
    Ok(out)
}

/// Minimal zero-dependency FIPS 180-4 SHA-256 implementation for PKCE S256 challenges.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Generates a fresh PKCE S256 verifier, challenge, CSRF state, and OpenAI Codex authorize URL.
pub fn create_codex_pkce_flow() -> CodexPkceFlow {
    let mut raw = Vec::with_capacity(32);
    raw.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    raw.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    let verifier = base64url_encode(&raw);
    let digest = sha256(verifier.as_bytes());
    let challenge = base64url_encode(&digest);
    let state = uuid::Uuid::new_v4().simple().to_string();

    let query = [
        ("response_type", "code"),
        ("client_id", CODEX_OAUTH_CLIENT_ID),
        ("redirect_uri", CODEX_OAUTH_REDIRECT_URI),
        ("scope", CODEX_OAUTH_SCOPE),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", "pi"),
    ]
    .iter()
    .map(|(k, v)| format!("{k}={}", percent_encode(v)))
    .collect::<Vec<_>>()
    .join("&");

    CodexPkceFlow {
        verifier,
        challenge,
        state,
        authorize_url: format!("{CODEX_OAUTH_AUTHORIZE_URL}?{query}"),
    }
}

/// Extracts `chatgpt_account_id`, `exp` (ms), and `email` from a Codex JWT access token.
pub fn extract_codex_jwt_claims(token: &str) -> Option<CodexJwtClaims> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let payload_bytes = base64url_decode(parts[1]).ok()?;
    let payload: Value = serde_json::from_slice(&payload_bytes).ok()?;
    let account_id = payload
        .get(CODEX_JWT_AUTH_CLAIM)
        .and_then(|v| v.get("chatgpt_account_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let exp_ms = payload.get("exp").and_then(|v| v.as_i64()).map(|s| s * 1000);
    let email = payload
        .get("https://api.openai.com/profile")
        .and_then(|v| v.get("email"))
        .and_then(|v| v.as_str())
        .or_else(|| payload.get("email").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Some(CodexJwtClaims {
        account_id,
        exp_ms,
        email,
    })
}

/// Parses a local `~/.codex/auth.json` file into a `CodexOAuthToken`.
pub fn parse_local_codex_auth_json(raw: &str, now_ms: i64) -> Result<CodexOAuthToken, String> {
    let parsed: Value = serde_json::from_str(raw).map_err(|e| format!("invalid auth.json: {e}"))?;
    let tokens_obj = parsed.get("tokens").unwrap_or(&parsed);
    let access_token = tokens_obj
        .get("access_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "auth.json missing tokens.access_token".to_string())?
        .to_string();
    let refresh_token = tokens_obj
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();

    let claims = extract_codex_jwt_claims(&access_token);
    let account_id = tokens_obj
        .get("account_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| claims.as_ref().and_then(|c| c.account_id.clone()));
    let email = claims.as_ref().and_then(|c| c.email.clone());
    let expires_at_ms = claims
        .as_ref()
        .and_then(|c| c.exp_ms)
        .unwrap_or(now_ms + 3600 * 1000);

    Ok(CodexOAuthToken {
        access_token,
        refresh_token,
        expires_at_ms,
        account_id,
        email,
        source: Some("local-codex-auth".into()),
    })
}

fn parse_oauth_token_response(raw_json: &Value, now_ms: i64, source: &str) -> Result<CodexOAuthToken, String> {
    let access_token = raw_json
        .get("access_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OAuth token response missing access_token".to_string())?
        .to_string();
    let refresh_token = raw_json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OAuth token response missing refresh_token".to_string())?
        .to_string();
    let expires_in = raw_json
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .unwrap_or(3600);
    let claims = extract_codex_jwt_claims(&access_token);
    Ok(CodexOAuthToken {
        access_token,
        refresh_token,
        expires_at_ms: now_ms + expires_in * 1000,
        account_id: claims.as_ref().and_then(|c| c.account_id.clone()),
        email: claims.as_ref().and_then(|c| c.email.clone()),
        source: Some(source.to_string()),
    })
}

/// Exchanges an authorization code + PKCE verifier for OpenAI Codex OAuth tokens.
pub async fn exchange_codex_oauth_code(
    client: &Client,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<CodexOAuthToken, String> {
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", CODEX_OAUTH_CLIENT_ID),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
    ];
    let body = form
        .iter()
        .map(|(k, v)| format!("{k}={}", percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&");

    let resp = client
        .post(CODEX_OAUTH_TOKEN_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Codex OAuth exchange network error: {e}"))?;

    if !resp.status().is_success() {
        let code_u16 = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Codex OAuth exchange failed ({code_u16}): {text}"));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("Codex OAuth exchange invalid JSON: {e}"))?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    parse_oauth_token_response(&json, now_ms, "oauth-browser")
}

/// Refreshes an expired OpenAI Codex OAuth access token using `refresh_token`.
pub async fn refresh_codex_oauth_token(
    client: &Client,
    refresh_token: &str,
) -> Result<CodexOAuthToken, String> {
    let body = format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}",
        percent_encode(refresh_token),
        percent_encode(CODEX_OAUTH_CLIENT_ID)
    );
    let resp = client
        .post(CODEX_OAUTH_TOKEN_URL)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Codex OAuth refresh network error: {e}"))?;

    if !resp.status().is_success() {
        let code_u16 = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Codex OAuth refresh failed ({code_u16}): {text}"));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("Codex OAuth refresh invalid JSON: {e}"))?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    parse_oauth_token_response(&json, now_ms, "oauth-refresh")
}

/// Resolves the Codex OAuth models listing URL (`https://chatgpt.com/backend-api/codex/models?client_version=...`).
pub fn resolve_codex_models_url(base_url: &str, client_version: &str) -> String {
    let raw = base_url.trim();
    let base = if raw.is_empty() {
        CODEX_DEFAULT_BASE_URL
    } else {
        raw
    };
    let normalized = base.trim_end_matches('/');
    let endpoint = if normalized.ends_with("/codex/models") {
        normalized.to_string()
    } else if normalized.ends_with("/codex/responses") {
        normalized.replace("/codex/responses", "/codex/models")
    } else if normalized.ends_with("/codex") {
        format!("{normalized}/models")
    } else {
        format!("{normalized}/codex/models")
    };
    format!("{endpoint}?client_version={}", percent_encode(client_version))
}

/// Fetches the live accessible model list for an authorized ChatGPT Codex OAuth account.
pub async fn discover_codex_oauth_models(
    client: &Client,
    base_url: &str,
    access_token: &str,
    account_id: &str,
    client_version: &str,
) -> Result<Vec<String>, String> {
    let ver = if client_version.trim().is_empty() {
        "0.171.0"
    } else {
        client_version.trim()
    };
    let url = resolve_codex_models_url(base_url, ver);
    let resp = client
        .get(&url)
        .header("authorization", format!("Bearer {access_token}"))
        .header("chatgpt-account-id", account_id)
        .header("originator", "codex_cli_rs")
        .header("user-agent", format!("codex_cli_rs/{ver}"))
        .header("accept", "application/json")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("拉取 Codex 模型列表网络失败 ({url}): {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "拉取 Codex 模型列表失败 (HTTP {status}): {}",
            body.chars().take(240).collect::<String>()
        ));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("Codex 模型列表响应不是有效 JSON: {e}"))?;

    let mut visible = Vec::new();
    let mut all = Vec::new();
    let push_unique = |target: &mut Vec<String>, raw: &str| {
        let t = raw.trim();
        if !t.is_empty() && !target.iter().any(|x| x == t) {
            target.push(t.to_string());
        }
    };
    if let Some(arr) = json
        .get("models")
        .or_else(|| json.get("data"))
        .and_then(|v| v.as_array())
    {
        for item in arr {
            let slug = item
                .get("slug")
                .or_else(|| item.get("id"))
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str());
            if let Some(s) = slug {
                push_unique(&mut all, s);
                let vis = item.get("visibility").and_then(|v| v.as_str()).unwrap_or("list");
                if vis == "list" {
                    push_unique(&mut visible, s);
                }
            }
        }
    }
    Ok(if !visible.is_empty() { visible } else { all })
}

/// Fetches live ChatGPT Codex subscription quota & credits from `GET {base}/wham/usage`.
pub async fn fetch_codex_oauth_usage(
    client: &Client,
    base_url: &str,
    access_token: &str,
    account_id: &str,
    client_version: &str,
) -> Result<Value, String> {
    let raw = base_url.trim();
    let base = if raw.is_empty() {
        CODEX_DEFAULT_BASE_URL
    } else {
        raw
    };
    let normalized = base.trim_end_matches('/');
    let root = normalized
        .strip_suffix("/codex/responses")
        .or_else(|| normalized.strip_suffix("/codex"))
        .unwrap_or(normalized);
    let url = format!("{root}/wham/usage");
    let ver = if client_version.trim().is_empty() {
        "0.171.0"
    } else {
        client_version.trim()
    };

    let mut last_err = String::new();
    let mut resp_opt = None;
    for (attempt, delay_ms) in [0_u64, 400, 900].into_iter().enumerate() {
        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
        let res = client
            .get(&url)
            .header("authorization", format!("Bearer {access_token}"))
            .header("chatgpt-account-id", account_id)
            .header("originator", "codex_cli_rs")
            .header("user-agent", format!("codex_cli_rs/{ver}"))
            .header("accept", "application/json")
            .header("connection", "close")
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await;
        match res {
            Ok(r) if r.status().is_server_error() && attempt < 2 => {
                last_err = format!("HTTP {}", r.status().as_u16());
                continue;
            }
            Ok(r) => {
                resp_opt = Some(r);
                break;
            }
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        }
    }
    let resp = resp_opt.ok_or_else(|| format!("拉取 Codex 额度网络失败: {last_err}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "拉取 Codex 额度失败 (HTTP {status}): {}",
            body.chars().take(200).collect::<String>()
        ));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Codex 额度响应不是有效 JSON: {e}"))?;

    let rate = body.get("rate_limit");
    let parse_win = |w: Option<&Value>| -> Value {
        let Some(obj) = w.and_then(|v| v.as_object()) else {
            return Value::Null;
        };
        serde_json::json!({
            "usedPercent": obj.get("used_percent").and_then(|v| v.as_f64()),
            "windowSeconds": obj.get("limit_window_seconds").and_then(|v| v.as_u64()),
            "resetAfterSeconds": obj.get("reset_after_seconds").and_then(|v| v.as_u64()),
            "resetAt": obj.get("reset_at").and_then(|v| v.as_i64()),
        })
    };
    let credits = body.get("credits").and_then(|v| v.as_object()).map(|c| {
        serde_json::json!({
            "hasCredits": c.get("has_credits").and_then(|v| v.as_bool()).unwrap_or(false),
            "unlimited": c.get("unlimited").and_then(|v| v.as_bool()).unwrap_or(false),
            "balance": c.get("balance").and_then(|v| v.as_str()),
        })
    });

    Ok(serde_json::json!({
        "ok": true,
        "planType": body.get("plan_type").and_then(|v| v.as_str()),
        "email": body.get("email").and_then(|v| v.as_str()),
        "allowed": rate.and_then(|r| r.get("allowed")).and_then(|v| v.as_bool()).unwrap_or(true),
        "limitReached": rate.and_then(|r| r.get("limit_reached")).and_then(|v| v.as_bool()).unwrap_or(false),
        "primaryWindow": parse_win(rate.and_then(|r| r.get("primary_window"))),
        "secondaryWindow": parse_win(rate.and_then(|r| r.get("secondary_window"))),
        "credits": credits,
    }))
}

/// Interrogate an HTTP OpenAI/Anthropic-compatible provider's model listing endpoint (`GET /v1/models` or `GET /models`),
/// aligned with DSH `llm-pi-ai/src/discovery.ts`.
pub async fn discover_http_models(
    client: &Client,
    protocol: &str,
    base_url: &str,
    api_key: Option<&str>,
    headers: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("Base URL 不能为空".into());
    }
    let is_anthropic = protocol.eq_ignore_ascii_case("anthropic");
    let url = if is_anthropic {
        let root = base.strip_suffix("/v1").unwrap_or(base);
        format!("{root}/v1/models?limit=1000")
    } else if base.ends_with("/v1") {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    };

    let mut req = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(12));
    if is_anthropic {
        req = req.header("anthropic-version", "2023-06-01");
        if let Some(k) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("x-api-key", k);
        }
    } else if let Some(k) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("authorization", format!("Bearer {k}"));
    }
    for (hk, hv) in headers {
        if !hk.trim().is_empty() {
            req = req.header(hk.trim(), hv.trim());
        }
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("拉取模型列表网络失败 ({url}): {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "拉取模型列表失败 (HTTP {status} {url}): {}",
            body.chars().take(240).collect::<String>()
        ));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("模型列表响应不是有效 JSON: {e}"))?;

    let mut out = Vec::new();
    let mut push_id = |raw: &str| {
        let t = raw.trim();
        if !t.is_empty() && !out.iter().any(|x| x == t) {
            out.push(t.to_string());
        }
    };
    if let Some(arr) = json.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                push_id(id);
            }
        }
    }
    if let Some(arr) = json.get("models").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item
                .get("id")
                .and_then(|v| v.as_str())
                .or_else(|| item.get("name").and_then(|v| v.as_str()))
            {
                push_id(id);
            }
        }
    }
    if let Some(obj) = json.get("models").and_then(|v| v.as_object()) {
        for k in obj.keys() {
            push_id(k);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_standard_vector_and_pkce_builds_valid_authorize_url() {
        let digest = sha256(b"abc");
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let flow = create_codex_pkce_flow();
        assert!(flow.authorize_url.starts_with("https://auth.openai.com/oauth/authorize?"));
        assert!(flow.authorize_url.contains("client_id=app_EMoamEEZ73f0CkXaXp7hrann"));
        assert!(flow.authorize_url.contains("code_challenge_method=S256"));
        assert!(flow.authorize_url.contains(&format!("code_challenge={}", flow.challenge)));
        assert!(flow.authorize_url.contains(&format!("state={}", flow.state)));
    }

    #[test]
    fn extracts_chatgpt_account_id_and_parses_local_codex_auth_json() {
        let header = base64url_encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let payload = base64url_encode(
            br#"{"exp":2000000000,"https://api.openai.com/auth":{"chatgpt_account_id":"acct_test_123"},"https://api.openai.com/profile":{"email":"dev@example.com"}}"#,
        );
        let jwt = format!("{header}.{payload}.sig");
        let claims = extract_codex_jwt_claims(&jwt).unwrap();
        assert_eq!(claims.account_id.as_deref(), Some("acct_test_123"));
        assert_eq!(claims.exp_ms, Some(2_000_000_000_000));
        assert_eq!(claims.email.as_deref(), Some("dev@example.com"));

        let raw = serde_json::json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "access_token": jwt,
                "refresh_token": "rt_dummy_value",
                "account_id": "acct_test_123"
            }
        })
        .to_string();
        let tok = parse_local_codex_auth_json(&raw, 1_700_000_000_000).unwrap();
        assert_eq!(tok.account_id.as_deref(), Some("acct_test_123"));
        assert_eq!(tok.email.as_deref(), Some("dev@example.com"));
        assert_eq!(tok.expires_at_ms, 2_000_000_000_000);
        assert!(!tok.is_expired_at(1_700_000_000_000, 60_000));
    }

    #[test]
    fn resolves_codex_responses_url_variants() {
        assert_eq!(
            resolve_codex_responses_url(""),
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(
            resolve_codex_responses_url("https://chatgpt.com/backend-api/"),
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(
            resolve_codex_responses_url("https://chatgpt.com/backend-api/codex"),
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(
            resolve_codex_responses_url("https://chatgpt.com/backend-api/codex/responses"),
            "https://chatgpt.com/backend-api/codex/responses"
        );
    }
}
