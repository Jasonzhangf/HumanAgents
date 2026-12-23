use crate::{write_file_atomic, KernelError, KernelRuntime};
use ha_operators::codex_oauth_op::{
    create_codex_pkce_flow, discover_codex_oauth_models, discover_http_models,
    exchange_codex_oauth_code, fetch_codex_oauth_usage, parse_local_codex_auth_json,
    refresh_codex_oauth_token, CodexOAuthStatusView, CodexOAuthToken, CODEX_CATALOG_MODELS,
    CODEX_DEFAULT_BASE_URL, CODEX_OAUTH_CALLBACK_PORT, CODEX_OAUTH_REDIRECT_URI,
};
use ha_types::{
    MessageRole, ModelEndpointConfig, ModelMessage, ModelRequest, ProviderProtocol,
};
use pipeline_runtime::operators::parse_gate;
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
    #[serde(default)]
    pub persist: bool,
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
    let home = ha_types::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".codex").join("auth.json").is_file()
}

fn set_owner_only_permissions(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            eprintln!("[ha-runtime][codex_oauth] set_permissions failed: {err}");
        }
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
            if let Err(err) = std::fs::create_dir_all(parent) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][codex_oauth] create_dir_all failed: {err}");
                }
            }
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
        let home = ha_types::home_dir().unwrap_or_else(|| PathBuf::from("."));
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
            if let Err(err) = std::fs::remove_file(&path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][codex_oauth] remove_file failed: {err}");
                }
            }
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
                    if let Err(err) = sock.write_all(resp.as_bytes()).await {
                        eprintln!("[ha-runtime][codex_oauth] sock write_all failed: {err}");
                    }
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
                    if let Err(err) = sock.write_all(resp.as_bytes()).await {
                        eprintln!("[ha-runtime][codex_oauth] sock write_all failed: {err}");
                    }
                    continue;
                }

                match exchange_codex_oauth_code(&runtime.client, got_code, &verifier, CODEX_OAUTH_REDIRECT_URI).await {
                    Ok(token) => {
                        if let Err(err) = runtime.save_codex_oauth_token(&pid_clone, &token) {
                            eprintln!("[ha-runtime][codex_oauth] save_codex_oauth_token failed: {err}");
                        }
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
                        if let Err(err) = sock.write_all(resp.as_bytes()).await {
                            eprintln!("[ha-runtime][codex_oauth] sock write_all failed: {err}");
                        }
                        break;
                    }
                    Err(err) => {
                        let html = oauth_html_page("Codex OAuth 换取令牌失败", &err, false);
                        let resp = format!(
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        if let Err(err) = sock.write_all(resp.as_bytes()).await {
                            eprintln!("[ha-runtime][codex_oauth] sock write_all failed: {err}");
                        }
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
        if let Err(err) = self.save_codex_oauth_token(provider_id, &refreshed) {
            eprintln!("[ha-runtime][codex_oauth] save_codex_oauth_token failed: {err}");
        }
        Ok(refreshed)
    }

    /// Merges discovered models into an existing provider pool entry and persists to `config.toml`.
    fn persist_discovered_models(
        &self,
        provider_id: &str,
        models: &[String],
    ) -> Result<Option<Value>, KernelError> {
        let clean_id = provider_id.trim();
        if clean_id.is_empty() || models.is_empty() {
            return Ok(None);
        }
        let existing = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.provider_pool.get(clean_id).cloned()
        };
        let Some(mut entry) = existing else {
            return Ok(None);
        };
        let mut merged: Vec<String> = Vec::with_capacity(models.len() + entry.models.len());
        for raw in models.iter().chain(entry.models.iter()) {
            let t = raw.trim();
            if !t.is_empty() && !merged.iter().any(|x| x == t) {
                merged.push(t.to_string());
            }
        }
        if merged.is_empty() {
            return Ok(None);
        }
        entry.models = merged;
        if entry.model.as_deref().map(str::trim).unwrap_or("").is_empty() {
            entry.model = entry.models.first().cloned();
        }
        let view = self.upsert_provider_pool_entry(entry)?;
        Ok(Some(view))
    }

    fn attach_persisted_models(
        &self,
        req: &ProviderDiscoverReq,
        models: &[String],
        payload: &mut Value,
    ) -> Result<(), KernelError> {
        if !req.persist || models.is_empty() {
            return Ok(());
        }
        let Some(pid) = parse_gate::first_non_empty(&[req.id.as_deref()]) else {
            return Ok(());
        };
        if let Some(view) = self.persist_discovered_models(pid, models)? {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("persisted".into(), Value::Bool(true));
                if let Some(pool) = view.get("pool") {
                    obj.insert("pool".into(), pool.clone());
                }
            }
        }
        Ok(())
    }

    /// Discovers available models for a provider draft (live `/codex/models` for authorized Codex OAuth, `/v1/models` for HTTP).
    pub async fn discover_provider_models(&self, req: &ProviderDiscoverReq) -> Result<Value, KernelError> {
        let kind = ha_operators::runtime_policy_tables::resolve_provider_discovery_kind(&req.kind);
        if kind == ha_operators::runtime_policy_tables::ProviderDiscoveryKind::CodexOAuth {
            let pid = parse_gate::first_non_empty(&[req.id.as_deref()]);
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
                    let mut payload = json!({
                        "ok": true,
                        "source": "codex-live",
                        "clientVersion": ver,
                        "models": live_models,
                        "oauthStatus": self.codex_oauth_status(id),
                        "hasLocalCodexAuth": has_local_codex_auth_file(),
                    });
                    self.attach_persisted_models(req, &live_models, &mut payload)?;
                    return Ok(payload);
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
        if kind == ha_operators::runtime_policy_tables::ProviderDiscoveryKind::Agy {
            let res = match self.cli_backend_plugin("agy") {
                Some(plugin) => plugin.list_models().await,
                None => Err("AGY CLI 插件未加载".to_string()),
            };
            match res {
                Ok(models) => {
                    let mut payload = json!({
                        "ok": true,
                        "source": "agy-cli",
                        "models": models,
                        "note": "已从本机 `agy models` 拉取实时可用模型列表",
                    });
                    self.attach_persisted_models(req, &models, &mut payload)?;
                    return Ok(payload);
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
        if kind == ha_operators::runtime_policy_tables::ProviderDiscoveryKind::Pi {
            let res = match self.cli_backend_plugin("pi") {
                Some(plugin) => plugin.list_models().await,
                None => Err("Pi CLI 插件未加载".to_string()),
            };
            match res {
                Ok(models) => {
                    let mut payload = json!({
                        "ok": true,
                        "source": "pi-cli",
                        "models": models,
                        "note": "已从本机 `pi --list-models` 拉取实时可用模型列表",
                    });
                    self.attach_persisted_models(req, &models, &mut payload)?;
                    return Ok(payload);
                }
                Err(e) => {
                    return Ok(json!({
                        "ok": false,
                        "source": "pi-cli",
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
        let mut payload = json!({
            "ok": true,
            "source": "endpoint",
            "models": models,
        });
        self.attach_persisted_models(req, &models, &mut payload)?;
        Ok(payload)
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
        let discovery_kind = ha_operators::runtime_policy_tables::resolve_provider_discovery_kind(kind);
        if discovery_kind == ha_operators::runtime_policy_tables::ProviderDiscoveryKind::Agy {
            let target_model = entry
                .as_ref()
                .and_then(|e| e.model.as_deref().or_else(|| e.models.first().map(String::as_str)));
            let plugin = self
                .cli_backend_plugin("agy")
                .ok_or_else(|| KernelError::Invalid("AGY CLI 插件未加载".into()))?;
            let mut usage = plugin
                .fetch_usage(target_model)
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
        if discovery_kind != ha_operators::runtime_policy_tables::ProviderDiscoveryKind::CodexOAuth {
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
        let kind_raw = req.kind.trim().to_ascii_lowercase();
        let kind = ha_operators::runtime_policy_tables::resolve_provider_discovery_kind(&req.kind);
        let stored_entry = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|id| {
                let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                st.provider_pool.get(id).cloned()
            });

        let endpoint = if kind == ha_operators::runtime_policy_tables::ProviderDiscoveryKind::CodexOAuth {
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
                .or_else(|| stored_entry.as_ref().and_then(|e| e.model.as_deref()).map(str::trim).filter(|s| !s.is_empty()))
                .or_else(|| stored_entry.as_ref().and_then(|e| e.models.first().map(String::as_str)).map(str::trim).filter(|s| !s.is_empty()))
                .ok_or_else(|| KernelError::Invalid("探针验证缺少 model 配置（未传入 model 且 provider 未配置默认模型），拒绝回退到硬编码模型。".into()))?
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
                first_response_timeout_ms: stored_entry
                    .as_ref()
                    .map(|entry| entry.first_response_timeout_ms)
                    .unwrap_or(ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS),
                max_tokens: stored_entry
                    .as_ref()
                    .map(|entry| entry.max_tokens)
                    .unwrap_or(ha_config::DEFAULT_MAX_OUTPUT_TOKENS),
                extra_headers,
                reasoning_effort: None,
            }
        } else if kind == ha_operators::runtime_policy_tables::ProviderDiscoveryKind::Agy {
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
            let plugin = self
                .cli_backend_plugin("agy")
                .ok_or_else(|| KernelError::Invalid("AGY CLI 插件未加载".into()))?;
            match plugin.probe_model(model, effort).await {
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
        } else if kind == ha_operators::runtime_policy_tables::ProviderDiscoveryKind::Pi {
            let model = req
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| stored_entry.as_ref().and_then(|e| e.models.first().map(String::as_str)))
                .or_else(|| stored_entry.as_ref().and_then(|e| e.model.as_deref()))
                .ok_or_else(|| KernelError::Invalid("请先从 `pi --list-models` 选择要测试的模型".into()))?;
            let effort = stored_entry
                .as_ref()
                .and_then(|e| e.effort.as_deref());
            let plugin = self
                .cli_backend_plugin("pi")
                .ok_or_else(|| KernelError::Invalid("Pi CLI 插件未加载".into()))?;
            match plugin.probe_model(model, effort).await {
                Ok((preview, latency_ms)) => {
                    return Ok(json!({
                        "ok": true,
                        "model": model,
                        "latencyMs": latency_ms,
                        "replyPreview": preview,
                    }));
                }
                Err(e) => return Err(KernelError::Invalid(format!("Pi 探针失败：{e}"))),
            }
        } else {
            let proto_str = req
                .protocol
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| stored_entry.as_ref().and_then(|e| e.protocol.as_deref()))
                .unwrap_or("responses");
            let protocol = ProviderProtocol::parse_wire(proto_str)
                .unwrap_or(ProviderProtocol::Responses);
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
                first_response_timeout_ms: stored_entry
                    .as_ref()
                    .map(|entry| entry.first_response_timeout_ms)
                    .unwrap_or(ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS),
                max_tokens: stored_entry
                    .as_ref()
                    .map(|entry| entry.max_tokens)
                    .unwrap_or(ha_config::DEFAULT_MAX_OUTPUT_TOKENS),
                extra_headers,
                reasoning_effort: None,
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

        let probe_provider_id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&kind_raw);
        let probe_res = self
            .invoke_model_single_turn_with_options(
                &probe_req,
                probe_provider_id,
                "provider_probe",
                true,
                None,
                false,
                None,
                &mut |_| {},
            )
            .await;

        let latency_ms = started.elapsed().as_millis() as u64;
        match probe_res {
            Err(err) => Ok(json!({
                "ok": false,
                "model": model_name,
                "latencyMs": latency_ms,
                "error": format!("[{}] {}", err.code, err.message),
            })),
            Ok((reply, _)) => Ok(json!({
                "ok": true,
                "model": model_name,
                "latencyMs": latency_ms,
                "replyPreview": reply.trim().chars().take(80).collect::<String>(),
            })),
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            if let Err(err) = std::fs::remove_dir_all(&self.0) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("[ha-runtime][codex_oauth] remove_dir_all failed: {err}");
                }
            }
        }
    }

    #[tokio::test]
    async fn discover_provider_models_persists_models_to_pool_and_config_toml() {
        let base_tmp = PathBuf::from("/Volumes/extension/tmp/humanagent");
        if let Err(err) = std::fs::create_dir_all(&base_tmp) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][codex_oauth] create_dir_all failed: {err}");
            }
        }
        let root = TempDirGuard(base_tmp.join(format!("discover-persist-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(&root.0).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                if let Err(err) = sock.read(&mut buf).await {
                    eprintln!("[ha-runtime][codex_oauth] sock read failed: {err}");
                }
                let body = r#"{"data":[{"id":"model-alpha"},{"id":"model-beta"}]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                if let Err(err) = sock.write_all(resp.as_bytes()).await {
                    eprintln!("[ha-runtime][codex_oauth] sock write_all failed: {err}");
                }
            }
        });

        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(root.0.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        rt.upsert_provider_pool_entry(ha_config::ProviderPoolEntry {
            id: "mock-http".into(),
            kind: "http".into(),
            label: Some("Mock HTTP".into()),
            enabled: true,
            protocol: Some("responses".into()),
            base_url: Some(format!("http://{addr}/v1")),
            api_key: None,
            profile: None,
            model: Some("model-alpha".into()),
            models: vec!["model-alpha".into()],
            headers: BTreeMap::new(),
            effort: None,
            prompt_mode: None,
            custom_system_prompt: None,
            timeout_ms: None,
            first_response_timeout_ms: ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
            max_tokens: ha_config::DEFAULT_MAX_OUTPUT_TOKENS,
        })
        .unwrap();

        let res = rt
            .discover_provider_models(&ProviderDiscoverReq {
                id: Some("mock-http".into()),
                kind: "http".into(),
                protocol: Some("responses".into()),
                base_url: None,
                api_key: None,
                headers: BTreeMap::new(),
                persist: true,
            })
            .await
            .unwrap();
        if let Err(err) = server.await {
            eprintln!("[ha-runtime][codex_oauth] server await failed: {err}");
        }

        assert_eq!(res["ok"], json!(true));
        assert_eq!(res["persisted"], json!(true));
        assert_eq!(res["models"], json!(["model-alpha", "model-beta"]));

        let view = rt.get_provider_pool_config();
        let entry = view["pool"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "mock-http")
            .unwrap();
        assert_eq!(entry["models"], json!(["model-alpha", "model-beta"]));

        let toml_text = std::fs::read_to_string(root.0.join("config.toml")).unwrap();
        assert!(toml_text.contains("model-beta"), "config.toml must persist discovered models: {toml_text}");
    }
}
