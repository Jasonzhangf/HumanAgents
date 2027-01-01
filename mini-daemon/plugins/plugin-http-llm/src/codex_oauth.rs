//! OpenAI Codex (ChatGPT Subscription) OAuth credential store, local `~/.codex/auth.json`
//! import fallback, JWT claim extraction, and auto-refresh via `https://auth.openai.com/oauth/token`.
//!
//! Persists secrets atomically with mode `0600` under `<data_root>/oauth/codex-<providerId>.json`.
//! Never serialize [`CodexOAuthToken`] into public RPC/HTTP responses — return [`CodexOAuthStatusView`].

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CODEX_OAUTH_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const CODEX_OAUTH_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const CODEX_DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api";
pub const CODEX_JWT_AUTH_CLAIM: &str = "https://api.openai.com/auth";
pub const CODEX_REFRESH_SKEW_MS: i64 = 120_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexOAuthToken {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Safe public projection containing NO secret token strings.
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
            expired: self.is_expired_at(now_ms, CODEX_REFRESH_SKEW_MS),
            account_id: self.account_id.clone(),
            email: self.email.clone(),
            expires_at_ms: Some(self.expires_at_ms),
            source: self.source.clone(),
        }
    }
}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn sanitize_provider_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("providerId must not be empty".to_string());
    }
    let safe: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() || safe.chars().all(|c| c == '_') {
        return Err(format!("invalid providerId `{raw}`"));
    }
    Ok(safe)
}

pub fn oauth_token_path(data_root: &Path, provider_id: &str) -> Result<PathBuf, String> {
    let safe = sanitize_provider_id(provider_id)?;
    Ok(data_root.join("oauth").join(format!("codex-{safe}.json")))
}

pub fn default_local_codex_auth_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".codex").join("auth.json")
}

pub fn codex_responses_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/codex/responses") {
        trimmed.to_string()
    } else if trimmed.ends_with("/codex") {
        format!("{trimmed}/responses")
    } else {
        format!("{trimmed}/codex/responses")
    }
}

fn set_mode_0600(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod 0600 {} failed: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _path = path;
    }
    Ok(())
}

pub fn save_token_atomic_0600(
    data_root: &Path,
    provider_id: &str,
    token: &CodexOAuthToken,
) -> Result<PathBuf, String> {
    let path = oauth_token_path(data_root, provider_id)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("mkdir {} failed: {e}", parent.display()))?;
    }
    let body = serde_json::to_vec_pretty(token)
        .map_err(|e| format!("serialize oauth token failed: {e}"))?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut file = std::fs::File::create(&tmp)
        .map_err(|e| format!("create {} failed: {e}", tmp.display()))?;
    set_mode_0600(&tmp)?;
    file.write_all(&body)
        .map_err(|e| format!("write {} failed: {e}", tmp.display()))?;
    file.sync_all()
        .map_err(|e| format!("fsync {} failed: {e}", tmp.display()))?;
    drop(file);
    std::fs::rename(&tmp, &path)
        .map_err(|e| format!("rename {} -> {} failed: {e}", tmp.display(), path.display()))?;
    set_mode_0600(&path)?;
    Ok(path)
}

pub fn load_token(data_root: &Path, provider_id: &str) -> Option<CodexOAuthToken> {
    let path = oauth_token_path(data_root, provider_id).ok()?;
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<CodexOAuthToken>(&raw).ok()
}

pub fn remove_token(data_root: &Path, provider_id: &str) -> Result<bool, String> {
    let path = oauth_token_path(data_root, provider_id)?;
    if !path.exists() {
        return Ok(false);
    }
    std::fs::remove_file(&path).map_err(|e| format!("remove {} failed: {e}", path.display()))?;
    Ok(true)
}

pub fn status_view(data_root: &Path, provider_id: &str, now_ms: i64) -> CodexOAuthStatusView {
    match load_token(data_root, provider_id) {
        Some(tok) => tok.status_view(now_ms),
        None => CodexOAuthStatusView {
            authorized: false,
            expired: false,
            account_id: None,
            email: None,
            expires_at_ms: None,
            source: None,
        },
    }
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            b'=' => break,
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    for chunk in vals.chunks(4) {
        if chunk.len() < 2 {
            return None;
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk.len() >= 3 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() == 4 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    Some(out)
}

pub fn extract_jwt_claims(token: &str) -> Option<(Option<String>, Option<i64>, Option<String>)> {
    let mut parts = token.split('.');
    let _hdr = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let bytes = base64url_decode(payload_b64)?;
    let payload: Value = serde_json::from_slice(&bytes).ok()?;
    let account_id = payload
        .get(CODEX_JWT_AUTH_CLAIM)
        .and_then(|v| v.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let exp_ms = payload.get("exp").and_then(Value::as_i64).map(|s| s * 1000);
    let email = payload
        .get("https://api.openai.com/profile")
        .and_then(|v| v.get("email"))
        .and_then(Value::as_str)
        .or_else(|| payload.get("email").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Some((account_id, exp_ms, email))
}

pub fn parse_local_auth_json(raw: &str, now_ms: i64) -> Result<CodexOAuthToken, String> {
    let parsed: Value = serde_json::from_str(raw).map_err(|e| format!("invalid auth.json: {e}"))?;
    let tokens_obj = parsed.get("tokens").unwrap_or(&parsed);
    let access_token = tokens_obj
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "auth.json missing tokens.access_token".to_string())?
        .to_string();
    let refresh_token = tokens_obj
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let claims = extract_jwt_claims(&access_token);
    let account_id = tokens_obj
        .get("account_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| claims.as_ref().and_then(|c| c.0.clone()));
    let email = claims.as_ref().and_then(|c| c.2.clone());
    let expires_at_ms = claims
        .as_ref()
        .and_then(|c| c.1)
        .unwrap_or(now_ms + 3_600_000);
    Ok(CodexOAuthToken {
        access_token,
        refresh_token,
        expires_at_ms,
        account_id,
        email,
        source: Some("local-codex-auth".to_string()),
    })
}

pub fn import_local_auth(
    data_root: &Path,
    provider_id: &str,
    local_auth_path: Option<&Path>,
) -> Result<CodexOAuthStatusView, String> {
    let src = local_auth_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_local_codex_auth_path);
    let raw = std::fs::read_to_string(&src)
        .map_err(|e| format!("failed to read local Codex auth ({}): {e}", src.display()))?;
    let now = now_epoch_ms();
    let token = parse_local_auth_json(&raw, now)?;
    save_token_atomic_0600(data_root, provider_id, &token)?;
    Ok(token.status_view(now))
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

pub async fn refresh_token_http(
    client: &reqwest::Client,
    token_url: &str,
    refresh_token: &str,
) -> Result<CodexOAuthToken, String> {
    let body = format!(
        "grant_type=refresh_token&refresh_token={}&client_id={}",
        percent_encode(refresh_token),
        percent_encode(CODEX_OAUTH_CLIENT_ID)
    );
    let resp = client
        .post(token_url)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("Codex OAuth refresh network error: {e}"))?;
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Codex OAuth refresh failed ({code}): {text}"));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("Codex OAuth refresh invalid JSON: {e}"))?;
    let access_token = json
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OAuth token response missing access_token".to_string())?
        .to_string();
    let new_refresh = json
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(refresh_token)
        .to_string();
    let expires_in = json.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
    let claims = extract_jwt_claims(&access_token);
    let now = now_epoch_ms();
    Ok(CodexOAuthToken {
        access_token,
        refresh_token: new_refresh,
        expires_at_ms: claims
            .as_ref()
            .and_then(|c| c.1)
            .unwrap_or(now + expires_in * 1000),
        account_id: claims.as_ref().and_then(|c| c.0.clone()),
        email: claims.as_ref().and_then(|c| c.2.clone()),
        source: Some("oauth-refresh".to_string()),
    })
}

/// Returns a fresh OAuth token for `provider_id`, falling back to importing `~/.codex/auth.json`
/// when absent and auto-refreshing via `token_url` when expiry is within 120s.
pub async fn get_fresh_token(
    client: &reqwest::Client,
    data_root: &Path,
    provider_id: &str,
    token_url: &str,
    force_refresh: bool,
) -> Result<CodexOAuthToken, String> {
    let token = match load_token(data_root, provider_id) {
        Some(t) => t,
        None => {
            let local_path = default_local_codex_auth_path();
            if local_path.is_file() {
                import_local_auth(data_root, provider_id, Some(&local_path))?;
                load_token(data_root, provider_id)
                    .ok_or_else(|| "imported Codex auth missing after write".to_string())?
            } else {
                return Err(format!(
                    "Codex OAuth provider '{provider_id}' is not authorized (call oauth.import_local or configure ~/.codex/auth.json)"
                ));
            }
        }
    };
    let now = now_epoch_ms();
    if !force_refresh && !token.is_expired_at(now, CODEX_REFRESH_SKEW_MS) {
        return Ok(token);
    }
    if token.refresh_token.trim().is_empty() {
        return Err(format!(
            "Codex OAuth token for '{provider_id}' expired without refresh_token"
        ));
    }
    let mut refreshed = refresh_token_http(client, token_url, &token.refresh_token).await?;
    if refreshed.account_id.is_none() {
        refreshed.account_id = token.account_id.clone();
    }
    if refreshed.email.is_none() {
        refreshed.email = token.email.clone();
    }
    save_token_atomic_0600(data_root, provider_id, &refreshed)?;
    Ok(refreshed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_b64url(data: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b0 = chunk[0] as usize;
            let b1 = if chunk.len() > 1 { chunk[1] as usize } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] as usize } else { 0 };
            out.push(TABLE[b0 >> 2] as char);
            out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
            if chunk.len() > 1 {
                out.push(TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char);
            }
            if chunk.len() > 2 {
                out.push(TABLE[b2 & 0x3f] as char);
            }
        }
        out
    }

    fn fake_jwt(account_id: &str, email: &str, exp_secs: i64) -> String {
        let hdr = encode_b64url(br#"{"alg":"none","typ":"JWT"}"#);
        let payload = serde_json::json!({
            "exp": exp_secs,
            CODEX_JWT_AUTH_CLAIM: { "chatgpt_account_id": account_id },
            "https://api.openai.com/profile": { "email": email },
        })
        .to_string();
        format!("{hdr}.{}.sig", encode_b64url(payload.as_bytes()))
    }

    #[test]
    fn saves_0600_and_imports_local_auth_with_jwt_claims() {
        let tmp = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-http-llm-oauth-{}",
            std::process::id()
        ));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("clean stale tmp");
        }
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let auth_file = tmp.join("auth.json");
        let exp = (now_epoch_ms() / 1000) + 3600;
        let jwt = fake_jwt("acct_123", "dev@example.com", exp);
        std::fs::write(
            &auth_file,
            serde_json::json!({
                "tokens": { "access_token": jwt, "refresh_token": "rt_abc" }
            })
            .to_string(),
        )
        .expect("write auth.json");

        let view = import_local_auth(&tmp, "codex-main", Some(&auth_file)).expect("import");
        assert!(view.authorized);
        assert!(!view.expired);
        assert_eq!(view.account_id.as_deref(), Some("acct_123"));
        assert_eq!(view.email.as_deref(), Some("dev@example.com"));

        let saved_path = oauth_token_path(&tmp, "codex-main").expect("path");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&saved_path).expect("stat").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "oauth token file must be mode 0600");
        }
        assert!(remove_token(&tmp, "codex-main").expect("remove"));
        assert!(!status_view(&tmp, "codex-main", now_epoch_ms()).authorized);
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }

    #[tokio::test]
    async fn auto_refreshes_token_within_120s_skew() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let tmp = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-http-llm-refresh-{}",
            std::process::id()
        ));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("clean stale tmp");
        }
        let soon_exp = now_epoch_ms() + 60_000;
        let fresh_exp_secs = (now_epoch_ms() / 1000) + 7200;
        let fresh_jwt = fake_jwt("acct_refreshed", "u@example.com", fresh_exp_secs);
        save_token_atomic_0600(
            &tmp,
            "codex-sub",
            &CodexOAuthToken {
                access_token: "old_tok".to_string(),
                refresh_token: "rt_old".to_string(),
                expires_at_ms: soon_exp,
                account_id: Some("acct_old".to_string()),
                email: Some("u@example.com".to_string()),
                source: Some("local-codex-auth".to_string()),
            },
        )
        .expect("seed expiring token");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let jwt_ret = fresh_jwt.clone();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.expect("read");
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.contains("grant_type=refresh_token"));
            assert!(req.contains("refresh_token=rt_old"));
            let body = serde_json::json!({
                "access_token": jwt_ret,
                "refresh_token": "rt_new",
                "expires_in": 7200,
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.expect("write");
        });

        let client = reqwest::Client::new();
        let token = get_fresh_token(
            &client,
            &tmp,
            "codex-sub",
            &format!("http://{addr}/oauth/token"),
            false,
        )
        .await
        .expect("auto-refresh");
        server.await.expect("server join");
        assert_eq!(token.access_token, fresh_jwt);
        assert_eq!(token.refresh_token, "rt_new");
        assert_eq!(token.account_id.as_deref(), Some("acct_refreshed"));
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }

    #[test]
    fn normalizes_codex_responses_endpoint() {
        assert_eq!(
            codex_responses_endpoint("https://chatgpt.com/backend-api"),
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(
            codex_responses_endpoint("https://chatgpt.com/backend-api/codex/responses"),
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(
            codex_responses_endpoint("http://127.0.0.1:8080/codex/"),
            "http://127.0.0.1:8080/codex/responses"
        );
    }
}
