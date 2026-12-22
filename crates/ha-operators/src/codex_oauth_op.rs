use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use pipeline_runtime::operators::parse_gate;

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

pub use ha_types::{base64url_decode, base64url_encode};

/// FIPS 180-4 SHA-256 digest delegating to the workspace `sha2` crate (zero heap allocation).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).into()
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
            parse_gate::truncate_chars(&body, 240, "").0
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
            parse_gate::truncate_chars(&body, 200, "").0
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
        if let Some(k) = parse_gate::first_non_empty(&[api_key.as_deref()]) {
            req = req.header("x-api-key", k);
        }
        } else if let Some(k) = parse_gate::first_non_empty(&[api_key.as_deref()]) {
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
            parse_gate::truncate_chars(&body, 240, "").0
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
}
