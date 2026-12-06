use crate::{write_file_atomic, KernelError, KernelRuntime};
use ha_operators::codex_oauth_op::{
    create_codex_pkce_flow, discover_codex_oauth_models, discover_http_models,
    exchange_codex_oauth_code, fetch_codex_oauth_usage, parse_local_codex_auth_json,
    refresh_codex_oauth_token, CodexOAuthStatusView, CodexOAuthToken, CODEX_CATALOG_MODELS,
    CODEX_DEFAULT_BASE_URL, CODEX_OAUTH_CALLBACK_PORT, CODEX_OAUTH_REDIRECT_URI,
};
use ha_types::{
    MessageRole, ModelEndpointConfig, ModelEvent, ModelMessage, ModelRequest, ProviderProtocol,
    TaskSnapshot,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDiscoverReq {
    #[serde(default)]
    pub id: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProbeReq {
    #[serde(default)]
    pub id: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

pub fn detect_codex_client_version() -> String {
    if let Ok(out) = std::process::Command::new("codex").arg("--version").output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(ver) = text.split_whitespace().nth(1) {
                let clean = ver.trim();
                if !clean.is_empty() {
                    return clean.to_string();
                }
            }
        }
    }
    "0.171.0".to_string()
}

pub fn has_local_codex_auth_file() -> bool {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".codex").join("auth.json").is_file()
}

fn set_owner_only_permissions(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

fn parse_query_params(request_target: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some((_, query)) = request_target.split_once('?') else {
        return out;
    };
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            out.insert(percent_decode(k), percent_decode(v));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn oauth_html_page(title: &str, body: &str, ok: bool) -> String {
    let color = if ok { "#22c55e" } else { "#ef4444" };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head>\
         <body style=\"font-family:system-ui,-apple-system,sans-serif;background:#0f172a;color:#e2e8f0;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;\">\
         <div style=\"max-width:460px;padding:28px;border-radius:12px;border:1px solid #334155;background:#1e293b;\">\
         <h2 style=\"margin:0 0 10px 0;color:{color};\">{title}</h2>\
         <p style=\"margin:0;line-height:1.6;color:#cbd5e1;\">{body}</p>\
         </div></body></html>"
    )
}

impl KernelRuntime {
    pub fn codex_oauth_token_path(&self, provider_id: &str) -> PathBuf {
        let safe = provider_id
            .trim()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' })
            .collect::<String>();
        self.config
            .data_root
            .join("oauth")
            .join(format!("codex-{safe}.json"))
    }

    pub fn load_codex_oauth_token(&self, provider_id: &str) -> Option<CodexOAuthToken> {
        let path = self.codex_oauth_token_path(provider_id);
        let raw = std::fs::read_to_string(path).ok()?;
        serde_json::from_str::<CodexOAuthToken>(&raw).ok()
    }

    pub fn save_codex_oauth_token(
        &self,
        provider_id: &str,
        token: &CodexOAuthToken,
    ) -> Result<(), String> {
        let path = self.codex_oauth_token_path(provider_id);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = serde_json::to_string_pretty(token)
            .map_err(|e| format!("failed to serialize oauth token: {e}"))?;
        write_file_atomic(&path, &body).map_err(|e| format!("failed to write oauth token: {e}"))?;
        set_owner_only_permissions(&path);
        Ok(())
    }

    pub fn codex_oauth_status(&self, provider_id: &str) -> CodexOAuthStatusView {
        let now_ms = chrono::Utc::now().timestamp_millis();
        match self.load_codex_oauth_token(provider_id) {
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

    /// Imports existing local `~/.codex/auth.json` tokens into `~/.humanagent/oauth/codex-<id>.json`.
    pub fn import_local_codex_oauth(&self, provider_id: &str) -> Result<Value, KernelError> {
        let clean_id = ha_config::sanitize_provider_id(provider_id).map_err(KernelError::Invalid)?;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let local_auth = home.join(".codex").join("auth.json");
        let raw = std::fs::read_to_string(&local_auth).map_err(|e| {
            KernelError::Invalid(format!(
                "无法读取本机 Codex 登录态 ({}): {e}",
                local_auth.display()
            ))
        })?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let token = parse_local_codex_auth_json(&raw, now_ms).map_err(KernelError::Invalid)?;
        self.save_codex_oauth_token(&clean_id, &token)
            .map_err(KernelError::Invalid)?;
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    /// Deletes stored OAuth credentials for a `codex-oauth` provider entry.
    pub fn disconnect_codex_oauth(&self, provider_id: &str) -> Result<Value, KernelError> {
        let clean_id = ha_config::sanitize_provider_id(provider_id).map_err(KernelError::Invalid)?;
        let path = self.codex_oauth_token_path(&clean_id);
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        let view = self.get_provider_pool_config();
        self.broadcast_update("providers.updated", view.clone());
        Ok(view)
    }

    /// Starts a browser PKCE OAuth login flow for a `codex-oauth` provider entry.
    /// Listens on `127.0.0.1:1455/auth/callback` (matching OpenAI Codex OAuth redirect URI) for up to 5 minutes.
    pub async fn start_codex_oauth_browser_login(self: &Arc<Self>, provider_id: &str) -> Result<Value, KernelError> {
        let clean_id = ha_config::sanitize_provider_id(provider_id).map_err(KernelError::Invalid)?;
        let flow = create_codex_pkce_flow();
        let listener = TcpListener::bind(("127.0.0.1", CODEX_OAUTH_CALLBACK_PORT))
            .await
            .map_err(|e| {
                KernelError::Invalid(format!(
                    "无法监听 OAuth 回调端口 127.0.0.1:{CODEX_OAUTH_CALLBACK_PORT} ({e})，请先关闭占用该端口的登录窗口，或直接使用「导入本机 ~/.codex 登录态」"
                ))
            })?;

        let runtime = Arc::clone(self);
        let expected_state = flow.state.clone();
        let verifier = flow.verifier.clone();
        let pid_clone = clean_id.clone();

        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
            while tokio::time::Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                let Ok(Ok((mut sock, _))) = tokio::time::timeout(remaining, listener.accept()).await else {
                    break;
                };
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req_text = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_text.lines().next().unwrap_or("");
                let target = first_line.split_whitespace().nth(1).unwrap_or("/");
                if !target.starts_with("/auth/callback") {
                    let html = oauth_html_page("无效路径", "仅支持 /auth/callback 回调。", false);
                    let resp = format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        html.len(),
                        html
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    continue;
                }
                let params = parse_query_params(target);
                let got_state = params.get("state").map(String::as_str).unwrap_or("");
                let got_code = params.get("code").map(String::as_str).unwrap_or("");
                if got_state != expected_state || got_code.is_empty() {
                    let html = oauth_html_page(
                        "Codex OAuth 校验失败",
                        "state 不匹配或缺少 authorization code，请返回 HumanAgent 重试。",
                        false,
                    );
                    let resp = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        html.len(),
                        html
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    continue;
                }

                match exchange_codex_oauth_code(&runtime.client, got_code, &verifier, CODEX_OAUTH_REDIRECT_URI).await {
                    Ok(token) => {
                        let _ = runtime.save_codex_oauth_token(&pid_clone, &token);
                        let view = runtime.get_provider_pool_config();
                        runtime.broadcast_update("providers.updated", view);
                        let html = oauth_html_page(
                            "Codex OAuth 授权成功",
                            "已安全保存 OAuth 令牌到 ~/.humanagent/oauth/，现在可以关闭此标签页并返回 HumanAgent。",
                            true,
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        break;
                    }
                    Err(err) => {
                        let html = oauth_html_page("Codex OAuth 换取令牌失败", &err, false);
                        let resp = format!(
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        });

        Ok(json!({
            "ok": true,
            "providerId": clean_id,
            "authorizeUrl": flow.authorize_url,
            "callbackPort": CODEX_OAUTH_CALLBACK_PORT,
        }))
    }

    /// Returns a fresh Codex OAuth access token for `provider_id`, auto-refreshing if within 60s of expiry.
    pub async fn get_fresh_codex_oauth_token(&self, provider_id: &str) -> Result<CodexOAuthToken, String> {
        let Some(token) = self.load_codex_oauth_token(provider_id) else {
            return Err(format!(
                "Codex OAuth provider '{provider_id}' 尚未授权。请在「系统设置 -> Provider 配置池」完成浏览器 OAuth 登录，或导入本机 ~/.codex/auth.json。"
            ));
        };
        let now_ms = chrono::Utc::now().timestamp_millis();
        if !token.is_expired_at(now_ms, 60_000) {
            return Ok(token);
        }
        if token.refresh_token.trim().is_empty() {
            return Err(format!(
                "Codex OAuth provider '{provider_id}' 令牌已过期且无 refresh_token，请重新登录授权。"
            ));
        }
        let mut refreshed = refresh_codex_oauth_token(&self.client, &token.refresh_token).await?;
        if refreshed.account_id.is_none() {
            refreshed.account_id = token.account_id.clone();
        }
        if refreshed.email.is_none() {
            refreshed.email = token.email.clone();
        }
        let _ = self.save_codex_oauth_token(provider_id, &refreshed);
        Ok(refreshed)
    }

    /// Discovers available models for a provider draft (live `/codex/models` for authorized Codex OAuth, `/v1/models` for HTTP).
    pub async fn discover_provider_models(&self, req: &ProviderDiscoverReq) -> Result<Value, KernelError> {
        let kind = req.kind.trim().to_ascii_lowercase();
        if kind == "codex-oauth" || kind == "codex" {
            let pid = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let oauth_status = pid.map(|id| self.codex_oauth_status(id));
            let base_url = req
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(CODEX_DEFAULT_BASE_URL);
            if let Some(id) = pid {
                if oauth_status.as_ref().map(|s| s.authorized).unwrap_or(false) {
                    let token = self
                        .get_fresh_codex_oauth_token(id)
                        .await
                        .map_err(KernelError::Invalid)?;
                    let account_id = token.account_id.as_deref().unwrap_or("");
                    let ver = detect_codex_client_version();
                    let live_models = discover_codex_oauth_models(
                        &self.client,
                        base_url,
                        &token.access_token,
                        account_id,
                        &ver,
                    )
                    .await
                    .map_err(KernelError::Invalid)?;
                    return Ok(json!({
                        "ok": true,
                        "source": "codex-live",
                        "clientVersion": ver,
                        "models": live_models,
                        "oauthStatus": self.codex_oauth_status(id),
                        "hasLocalCodexAuth": has_local_codex_auth_file(),
                    }));
                }
            }
            let models: Vec<String> = CODEX_CATALOG_MODELS.iter().map(|s| (*s).to_string()).collect();
            return Ok(json!({
                "ok": true,
                "source": "catalog-unauthenticated",
                "models": models,
                "oauthStatus": oauth_status,
                "hasLocalCodexAuth": has_local_codex_auth_file(),
                "note": "完成 OAuth 授权后将自动从 OpenAI Codex 拉取当前账号真实可用模型列表",
            }));
        }
        if kind == "agy" {
            match crate::agy_backend::list_agy_models().await {
                Ok(models) => {
                    return Ok(json!({
                        "ok": true,
                        "source": "agy-cli",
                        "models": models,
                        "note": "已从本机 `agy models` 拉取实时可用模型列表",
                    }));
                }
                Err(e) => {
                    return Ok(json!({
                        "ok": false,
                        "source": "agy-cli",
                        "models": [],
                        "error": e,
                    }));
                }
            }
        }
        let stored_entry = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|id| {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                st.provider_pool.get(id).cloned()
            });
        let protocol = req
            .protocol
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| stored_entry.as_ref().and_then(|e| e.protocol.as_deref()))
            .unwrap_or("responses");
        let base_url = req
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| stored_entry.as_ref().and_then(|e| e.base_url.as_deref()))
            .unwrap_or(&self.config.default_endpoint.base_url);
        let api_key = req
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| stored_entry.as_ref().and_then(|e| e.api_key.as_deref()));
        let mut headers = stored_entry
            .as_ref()
            .map(|e| e.headers.clone())
            .unwrap_or_default();
        for (k, v) in &req.headers {
            if !k.trim().is_empty() {
                headers.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        let models = discover_http_models(&self.client, protocol, base_url, api_key, &headers)
            .await
            .map_err(KernelError::Invalid)?;
        Ok(json!({
            "ok": true,
            "source": "endpoint",
            "models": models,
        }))
    }

    /// Fetches real-time subscription quota & credit balance for a `codex-oauth` provider (60s in-memory cache unless `force_refresh`).
    pub async fn get_provider_quota(&self, provider_id: &str, force_refresh: bool) -> Result<Value, KernelError> {
        let clean_id = ha_config::sanitize_provider_id(provider_id).map_err(KernelError::Invalid)?;
        if !force_refresh {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some((cached_at, cached_val)) = st.quota_cache.get(&clean_id) {
                if cached_at.elapsed() < Duration::from_secs(60) {
                    return Ok(cached_val.clone());
                }
            }
        }
        let entry = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.provider_pool.get(&clean_id).cloned()
        };
        let kind = entry
            .as_ref()
            .map(|e| e.kind.as_str())
            .unwrap_or("codex-oauth");
        if kind == "agy" {
            let target_model = entry
                .as_ref()
                .and_then(|e| e.model.as_deref().or_else(|| e.models.first().map(String::as_str)));
            let mut usage = crate::agy_backend::fetch_agy_usage(target_model)
                .await
                .map_err(KernelError::Invalid)?;
            if let Some(obj) = usage.as_object_mut() {
                obj.insert("providerId".into(), Value::String(clean_id.clone()));
            }
            {
                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                st.quota_cache.insert(clean_id, (Instant::now(), usage.clone()));
            }
            return Ok(usage);
        }
        if kind != "codex-oauth" && kind != "codex" {
            return Ok(json!({
                "ok": true,
                "supported": false,
                "note": "仅订阅型 Provider（Codex OAuth / AGY）支持实时额度查询",
            }));
        }
        let token = self
            .get_fresh_codex_oauth_token(&clean_id)
            .await
            .map_err(KernelError::Invalid)?;
        let account_id = token.account_id.as_deref().unwrap_or("");
        let base_url = entry
            .as_ref()
            .and_then(|e| e.base_url.as_deref())
            .unwrap_or(CODEX_DEFAULT_BASE_URL);
        let ver = detect_codex_client_version();
        let mut usage = fetch_codex_oauth_usage(
            &self.client,
            base_url,
            &token.access_token,
            account_id,
            &ver,
        )
        .await
        .map_err(KernelError::Invalid)?;
        if let Some(obj) = usage.as_object_mut() {
            obj.insert("supported".into(), Value::Bool(true));
            obj.insert("providerId".into(), Value::String(clean_id.clone()));
        }
        {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.quota_cache.insert(clean_id, (Instant::now(), usage.clone()));
        }
        Ok(usage)
    }

    /// Runs a minimal live 1-message probe against a provider draft to verify connectivity, auth, and protocol.
    pub async fn probe_provider(&self, req: &ProviderProbeReq) -> Result<Value, KernelError> {
        let started = Instant::now();
        let kind = req.kind.trim().to_ascii_lowercase();
        let stored_entry = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|id| {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                st.provider_pool.get(id).cloned()
            });

        let endpoint = if kind == "codex-oauth" || kind == "codex" {
            let pid = req
                .id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| KernelError::Invalid("请先填写唯一 Provider ID 并完成 OAuth 授权后再探针验证".into()))?;
            let token = self
                .get_fresh_codex_oauth_token(pid)
                .await
                .map_err(KernelError::Invalid)?;
            let account_id = token
                .account_id
                .clone()
                .ok_or_else(|| KernelError::Invalid("Codex OAuth 令牌缺少 chatgpt_account_id".into()))?;
            let mut extra_headers = stored_entry
                .as_ref()
                .map(|e| e.headers.clone())
                .unwrap_or_default();
            for (k, v) in &req.headers {
                if !k.trim().is_empty() {
                    extra_headers.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
            extra_headers.insert("chatgpt-account-id".into(), account_id);
            let model = req
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| stored_entry.as_ref().and_then(|e| e.models.first().map(String::as_str)))
                .unwrap_or("gpt-5.4")
                .to_string();
            let base_url = req
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| stored_entry.as_ref().and_then(|e| e.base_url.as_deref()))
                .unwrap_or(CODEX_DEFAULT_BASE_URL)
                .to_string();
            ModelEndpointConfig {
                protocol: ProviderProtocol::CodexResponses,
                base_url,
                api_key: Some(token.access_token),
                model,
                timeout_ms: Some(25_000),
                extra_headers,
            }
        } else if kind == "agy" {
            let model = req
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| stored_entry.as_ref().and_then(|e| e.models.first().map(String::as_str)))
                .or_else(|| stored_entry.as_ref().and_then(|e| e.model.as_deref()))
                .ok_or_else(|| KernelError::Invalid("请先从 `agy models` 选择要测试的模型".into()))?;
            let effort = stored_entry
                .as_ref()
                .and_then(|e| e.effort.as_deref());
            match crate::agy_backend::probe_agy_model(model, effort).await {
                Ok((preview, latency_ms)) => {
                    return Ok(json!({
                        "ok": true,
                        "model": model,
                        "latencyMs": latency_ms,
                        "replyPreview": preview,
                    }));
                }
                Err(e) => return Err(KernelError::Invalid(format!("AGY 探针失败：{e}"))),
            }
        } else {
            let proto_str = req
                .protocol
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| stored_entry.as_ref().and_then(|e| e.protocol.as_deref()))
                .unwrap_or("responses");
            let protocol = match proto_str {
                "anthropic" => ProviderProtocol::Anthropic,
                "codex-responses" => ProviderProtocol::CodexResponses,
                _ => ProviderProtocol::Responses,
            };
            let base_url = req
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| stored_entry.as_ref().and_then(|e| e.base_url.as_deref()))
                .unwrap_or(&self.config.default_endpoint.base_url)
                .to_string();
            let api_key = req
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| stored_entry.as_ref().and_then(|e| e.api_key.clone()));
            let model = req
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| stored_entry.as_ref().and_then(|e| e.models.first().map(String::as_str)))
                .or_else(|| stored_entry.as_ref().and_then(|e| e.model.as_deref()))
                .unwrap_or(&self.config.default_endpoint.model)
                .to_string();
            let mut extra_headers = stored_entry
                .as_ref()
                .map(|e| e.headers.clone())
                .unwrap_or_default();
            for (k, v) in &req.headers {
                if !k.trim().is_empty() {
                    extra_headers.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
            ModelEndpointConfig {
                protocol,
                base_url,
                api_key,
                model,
                timeout_ms: Some(25_000),
                extra_headers,
            }
        };

        let model_name = endpoint.model.clone();
        let probe_req = ModelRequest {
            endpoint,
            messages: vec![ModelMessage {
                role: MessageRole::User,
                content: "Reply with OK only.".into(),
                images: vec![],
                tool_calls: vec![],
                tool_call_id: None,
            }],
            tools: vec![],
            stream: true,
            cache_key: None,
            session_id: None,
        };

        let mut reply = String::new();
        let mut err_msg: Option<String> = None;
        ha_operators::invoke_model_codec(&self.client, &probe_req, |ev| match ev {
            ModelEvent::TextDelta { delta } => reply.push_str(&delta),
            ModelEvent::Completed { text, .. } => {
                if reply.is_empty() {
                    reply = text;
                }
            }
            ModelEvent::Error { code, message, .. } => {
                err_msg = Some(format!("[{code}] {message}"));
            }
            _ => {}
        })
        .await;

        let latency_ms = started.elapsed().as_millis() as u64;
        if let Some(err) = err_msg {
            return Ok(json!({
                "ok": false,
                "model": model_name,
                "latencyMs": latency_ms,
                "error": err,
            }));
        }
        Ok(json!({
            "ok": true,
            "model": model_name,
            "latencyMs": latency_ms,
            "replyPreview": reply.trim().chars().take(80).collect::<String>(),
        }))
    }

    fn role_routing_key_for_task(snap: &TaskSnapshot) -> &'static str {
        ha_operators::provider_routing_op::role_routing_key_for_task(snap)
    }

    /// Resolves the next untried backup endpoint for a task's role.
    /// For `ceo`, walks through ALL enabled providers across role configs and `provider_pool`
    /// as emergency backups, skipping any candidate whose endpoint fails to resolve.
    pub async fn resolve_next_fallback_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
        tried_providers: &mut std::collections::HashSet<String>,
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        let role_key = Self::role_routing_key_for_task(snap);
        let max_probes = if role_key == "ceo" { 16 } else { 1 };
        for _ in 0..max_probes {
            let fallback_spec = {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                ha_operators::provider_routing_op::resolve_next_fallback_provider_spec(
                    role_key,
                    tried_providers,
                    &st.subagent_defaults,
                    &st.provider_pool,
                    st.default_provider_id.as_deref(),
                    st.default_model_id.as_deref(),
                )
            };
            let Some((fb_provider, fb_model)) = fallback_spec else {
                return Ok(None);
            };
            let mut alt_snap = snap.clone();
            alt_snap.subagent_role = None;
            alt_snap.provider_id = Some(fb_provider.clone());
            alt_snap.model_override = fb_model;
            match self.resolve_live_endpoint_with_meta_for_task(&alt_snap).await {
                Ok((ep, pid, key_id)) => return Ok(Some((ep, pid, key_id))),
                Err(_) if role_key == "ceo" => {
                    tried_providers.insert(fb_provider);
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    /// Resolves the next healthy backup (fallback) endpoint from the ordered multi-level chain.
    pub async fn resolve_fallback_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
        failed_provider_id: &str,
    ) -> Result<Option<(ModelEndpointConfig, String, String)>, String> {
        let exclude = if failed_provider_id.trim().is_empty() {
            Vec::new()
        } else {
            vec![failed_provider_id.to_string()]
        };
        self.resolve_next_healthy_fallback_endpoint(snap, &exclude)
            .await
    }

    /// Resolves the live provider endpoint for Two-Tier Intake (`ceo` / `explicit`) directly from
    /// live `provider_pool` + `subagent_defaults` + `default_provider_id`, ensuring intake never
    /// falls back to stale `127.0.0.1:4444` or unauthenticated `codex-oauth`.
    pub async fn resolve_live_intake_endpoint_with_meta(
        &self,
        agent_key: &str,
    ) -> Result<(ModelEndpointConfig, String, String), String> {
        let role_key = if ha_types::ConsoleAgentRole::from_agent_key(agent_key)
            == ha_types::ConsoleAgentRole::Ceo
        {
            "ceo"
        } else {
            "explicit"
        };
        let (candidate_entry, chosen_model) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let role_cfg = st.subagent_defaults.get(role_key);
            let role_provider = role_cfg
                .and_then(|c| c.provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let role_model = role_cfg
                .and_then(|c| c.model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let effective_pid = role_provider.or_else(|| {
                st.default_provider_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
            let found = effective_pid.and_then(|pid| {
                st.provider_pool
                    .get(pid)
                    .or_else(|| st.provider_pool.get(ha_config::canonical_provider_id(pid)))
                    .cloned()
            });
            let model = found.as_ref().and_then(|entry| {
                ha_operators::provider_routing_op::resolve_model_for_provider_entry(
                    entry,
                    None,
                    role_model.as_deref(),
                    role_provider,
                    st.default_provider_id.as_deref(),
                    st.default_model_id.as_deref(),
                    None,
                )
            });
            (found, model)
        };

        let entry_opt = match candidate_entry {
            Some(e) if self.is_provider_auth_and_probe_routable(&e.id) => Some((e, chosen_model)),
            _ => self.resolve_first_routable_default_provider().map(|e| {
                let m = e
                    .model
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| e.models.first().cloned());
                (e, m)
            }),
        };

        if let Some((entry, model_opt)) = entry_opt {
            if entry.kind == "http" {
                let protocol = match entry.protocol.as_deref() {
                    Some("anthropic") => ProviderProtocol::Anthropic,
                    Some("responses") => ProviderProtocol::Responses,
                    _ => self.config.default_endpoint.protocol,
                };
                let base_url = entry
                    .base_url
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| self.config.default_endpoint.base_url.clone());
                if base_url.trim().is_empty() && self.config.provider_mode != "fake" {
                    return Err(format!(
                        "全局默认 Provider '{}' 未配置有效 baseUrl，请在系统设置中填写地址并通过 Probe 检测。",
                        entry.id
                    ));
                }
                let model = model_opt
                    .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
                    .or_else(|| entry.models.first().cloned())
                    .unwrap_or_else(|| self.config.default_endpoint.model.clone());
                let key_id = ha_operators::stats_op::redact_key_identifier(
                    &entry.kind,
                    entry.api_key.as_deref(),
                    None,
                );
                return Ok((
                    ModelEndpointConfig {
                        protocol,
                        base_url,
                        api_key: entry.api_key,
                        model,
                        timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
                        extra_headers: entry.headers,
                    },
                    entry.id,
                    key_id,
                ));
            }
            if entry.kind == "codex-oauth" {
                if let Ok(token) = self.get_fresh_codex_oauth_token(&entry.id).await {
                    if let Some(account_id) = token.account_id.clone() {
                        let mut extra_headers = entry.headers.clone();
                        extra_headers.insert("chatgpt-account-id".to_string(), account_id.clone());
                        let model = model_opt
                            .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
                            .or_else(|| entry.models.first().cloned())
                            .unwrap_or_else(|| "gpt-5.4".to_string());
                        let base_url = entry
                            .base_url
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| CODEX_DEFAULT_BASE_URL.to_string());
                        let key_id = ha_operators::stats_op::redact_key_identifier(
                            &entry.kind,
                            None,
                            Some(&account_id),
                        );
                        return Ok((
                            ModelEndpointConfig {
                                protocol: ProviderProtocol::CodexResponses,
                                base_url,
                                api_key: Some(token.access_token),
                                model,
                                timeout_ms: entry
                                    .timeout_ms
                                    .or(self.config.default_endpoint.timeout_ms),
                                extra_headers,
                            },
                            entry.id,
                            key_id,
                        ));
                    }
                }
            }
        }

        if self.config.provider_mode == "fake" || !self.config.default_endpoint.base_url.trim().is_empty() {
            let fallback_pid = self
                .state
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .default_provider_id
                .clone()
                .unwrap_or_else(|| "default".into());
            return Ok((
                self.config.default_endpoint.clone(),
                fallback_pid,
                "no-key".to_string(),
            ));
        }

        Err("未配置全局默认 Provider（或当前配置未通过 Probe 检测），请在系统设置中配置全局默认 Provider 并完成 Probe 验证。".to_string())
    }

    /// Single authoritative live endpoint resolver returning `(ModelEndpointConfig, provider_id, redacted_key_id)`.
    pub async fn resolve_live_endpoint_with_meta_for_task(
        &self,
        snap: &TaskSnapshot,
    ) -> Result<(ModelEndpointConfig, String, String), String> {
        let ep = self.resolve_live_endpoint_for_task(snap).await?;
        let role_key = Self::role_routing_key_for_task(snap);
        let (provider_id, kind) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let role_cfg = st.subagent_defaults.get(role_key);
            // Framework-Forced Role Binding: for subagent roles (planner / reviewer / worker),
            // configured role provider takes precedence over ad-hoc task providerId.
            let role_provider = role_cfg
                .and_then(|c| c.provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let snap_provider = snap
                .provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let effective_pid = (if snap.subagent_role.is_some() {
                role_provider.or(snap_provider)
            } else {
                snap_provider.or(role_provider)
            })
            .or_else(|| {
                st.default_provider_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(ha_config::canonical_provider_id)
            .unwrap_or_else(|| {
                if ep.protocol == ProviderProtocol::Anthropic {
                    "rcc-anthropic"
                } else if ep.protocol == ProviderProtocol::CodexResponses {
                    "codex-oauth"
                } else {
                    "rcc-responses"
                }
            });
            let k = st
                .provider_pool
                .get(effective_pid)
                .map(|e| e.kind.clone())
                .unwrap_or_else(|| {
                    if ep.protocol == ProviderProtocol::CodexResponses {
                        "codex-oauth".to_string()
                    } else {
                        "http".to_string()
                    }
                });
            (effective_pid.to_string(), k)
        };
        let acct = ep.extra_headers.get("chatgpt-account-id").map(String::as_str);
        let key_id = ha_operators::stats_op::redact_key_identifier(
            &kind,
            ep.api_key.as_deref(),
            acct,
        );
        Ok((ep, provider_id, key_id))
    }

    /// Single authoritative live endpoint resolver for any task turn.
    /// Reads live `provider_pool` + `subagent_defaults` + `default_provider_id`/`default_model_id`, and resolves Codex OAuth tokens on demand.
    pub async fn resolve_live_endpoint_for_task(
        &self,
        snap: &TaskSnapshot,
    ) -> Result<ModelEndpointConfig, String> {
        let role_key = Self::role_routing_key_for_task(snap);

        let (entry_opt, chosen_model) = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            let role_cfg = st.subagent_defaults.get(role_key);
            let role_model = role_cfg
                .and_then(|c| c.model.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let role_provider = role_cfg
                .and_then(|c| c.provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let snap_provider = snap
                .provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            // Framework-Forced Role Binding: subagent roles (planner / reviewer / worker) strictly
            // follow configured role provider over ad-hoc providerId.
            let effective_pid = (if snap.subagent_role.is_some() {
                role_provider.or(snap_provider)
            } else {
                snap_provider.or(role_provider)
            })
            .or_else(|| {
                st.default_provider_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });

            let found = effective_pid.and_then(|pid| {
                st.provider_pool
                    .get(pid)
                    .or_else(|| st.provider_pool.get(ha_config::canonical_provider_id(pid)))
                    .cloned()
            });
            let resolved_model = found.as_ref().and_then(|entry| {
                ha_operators::provider_routing_op::resolve_model_for_provider_entry(
                    entry,
                    snap.model_override.as_deref(),
                    role_model.as_deref(),
                    role_provider,
                    st.default_provider_id.as_deref(),
                    st.default_model_id.as_deref(),
                    snap_provider,
                )
            });
            (found, resolved_model)
        };

        let Some(mut entry) = entry_opt else {
            if let Some(routable_default) = self.resolve_first_routable_default_provider() {
                let mut alt_snap = snap.clone();
                alt_snap.subagent_role = None;
                alt_snap.provider_id = Some(routable_default.id);
                alt_snap.model_override = None;
                return Box::pin(self.resolve_live_endpoint_for_task(&alt_snap)).await;
            }
            if self.config.provider_mode != "fake"
                && self.config.default_endpoint.base_url.trim().is_empty()
            {
                return Err("未配置全局默认 Provider（或当前配置未通过 Probe 检测），请在系统设置中配置全局默认 Provider 并完成 Probe 验证。".to_string());
            }
            return Ok(snap
                .provider_id
                .as_deref()
                .and_then(|pid| {
                    self.config
                        .providers
                        .get(pid)
                        .or_else(|| self.config.providers.get(ha_config::canonical_provider_id(pid)))
                })
                .cloned()
                .unwrap_or_else(|| self.config.default_endpoint.clone()));
        };

        let mut chosen_model = chosen_model;
        if !self.is_provider_auth_and_probe_routable(&entry.id) {
            if let Some(routable_default) = self.resolve_first_routable_default_provider() {
                if routable_default.id != entry.id {
                    entry = routable_default;
                    chosen_model = entry
                        .model
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| entry.models.first().cloned());
                }
            }
        }

        if !entry.enabled {
            return Err(format!("Provider '{}' 已被停用，请在系统设置中启用或切换默认 Provider。", entry.id));
        }

        if entry.kind == "codex-oauth" {
            let token = self.get_fresh_codex_oauth_token(&entry.id).await?;
            let account_id = token.account_id.clone().ok_or_else(|| {
                format!(
                    "Codex OAuth provider '{}' 的令牌缺少 chatgpt_account_id，请重新授权。",
                    entry.id
                )
            })?;
            let mut extra_headers = entry.headers.clone();
            extra_headers.insert("chatgpt-account-id".to_string(), account_id);
            let model = chosen_model
                .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
                .or_else(|| entry.models.first().cloned())
                .unwrap_or_else(|| "gpt-5.4".to_string());
            let base_url = entry
                .base_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| CODEX_DEFAULT_BASE_URL.to_string());
            return Ok(ModelEndpointConfig {
                protocol: ProviderProtocol::CodexResponses,
                base_url,
                api_key: Some(token.access_token),
                model,
                timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
                extra_headers,
            });
        }

        if entry.kind == "agy" {
            let model = chosen_model
                .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
                .or_else(|| entry.models.first().cloned())
                .ok_or_else(|| format!("AGY provider '{}' 未配置模型，请先拉取 `agy models` 并选择模型", entry.id))?;
            let pm = entry
                .prompt_mode
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("humanagent");
            let eff = entry
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("medium");
            return Ok(ModelEndpointConfig {
                protocol: ProviderProtocol::Responses,
                base_url: format!("agy://{pm}?effort={eff}"),
                api_key: None,
                model,
                timeout_ms: entry.timeout_ms,
                extra_headers: BTreeMap::new(),
            });
        }

        let protocol = match entry.protocol.as_deref() {
            Some("anthropic") => ProviderProtocol::Anthropic,
            Some("codex-responses") => ProviderProtocol::CodexResponses,
            Some("responses") => ProviderProtocol::Responses,
            _ => self.config.default_endpoint.protocol,
        };
        let base_url = entry
            .base_url
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.config.default_endpoint.base_url.clone());
        if base_url.trim().is_empty() && self.config.provider_mode != "fake" {
            return Err(format!(
                "Provider '{}' 未配置有效 baseUrl，请在系统设置中填写地址并通过 Probe 检测。",
                entry.id
            ));
        }
        let model = chosen_model
            .or_else(|| entry.model.clone().filter(|s| !s.trim().is_empty()))
            .or_else(|| entry.models.first().cloned())
            .unwrap_or_else(|| self.config.default_endpoint.model.clone());
        Ok(ModelEndpointConfig {
            protocol,
            base_url,
            api_key: entry.api_key.clone(),
            model,
            timeout_ms: entry.timeout_ms.or(self.config.default_endpoint.timeout_ms),
            extra_headers: entry.headers.clone(),
        })
    }
}
