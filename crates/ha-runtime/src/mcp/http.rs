//! Streamable HTTP JSON-RPC 2.0 MCP transport supporting JSON and SSE (`text/event-stream`)
//! responses plus `Mcp-Session-Id` session continuity.

use ha_operators::mcp_op::{
    build_mcp_initialize_request, build_mcp_initialized_notification,
    parse_mcp_sse_jsonrpc_response,
};
use ha_types::McpServerConfig;
use reqwest::Client;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;

pub(super) struct HttpMcpTransport {
    server_name: String,
    url: String,
    headers: BTreeMap<String, String>,
    client: Client,
    session_id: Mutex<Option<String>>,
    next_id: AtomicU64,
    default_timeout: Duration,
}

impl HttpMcpTransport {
    pub(super) async fn connect(
        server_name: &str,
        cfg: &McpServerConfig,
        client: Client,
    ) -> Result<Self, String> {
        let url = cfg
            .url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("MCP HTTP server `{server_name}` missing `url`"))?
            .to_string();

        let startup_timeout = Duration::from_secs(cfg.startup_timeout_secs.unwrap_or(15).max(1));
        let default_timeout = Duration::from_secs(cfg.tool_timeout_secs.unwrap_or(60).max(1));

        let transport = Self {
            server_name: server_name.to_string(),
            url,
            headers: cfg.headers.clone(),
            client,
            session_id: Mutex::new(None),
            next_id: AtomicU64::new(1),
            default_timeout,
        };

        let init_id = transport.alloc_id();
        let init_req = build_mcp_initialize_request(init_id);
        transport
            .send_request_with_timeout(init_id, &init_req, startup_timeout, true)
            .await
            .map_err(|e| format!("MCP `{server_name}` HTTP initialize failed: {e}"))?;

        let notif = build_mcp_initialized_notification();
        if let Err(err) = transport.post_notification(&notif, startup_timeout).await {
            eprintln!("[ha-runtime][mcp] `{server_name}` initialized notification warning: {err}");
        }
        Ok(transport)
    }

    pub(super) fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn post_notification(&self, payload: &Value, timeout: Duration) -> Result<(), String> {
        let mut req = self
            .client
            .post(&self.url)
            .timeout(timeout)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(sid) = self.session_id.lock().await.clone() {
            req = req.header("Mcp-Session-Id", sid);
        }
        let resp = req
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("HTTP send error: {e}"))?;
        let status = resp.status();
        if !status.is_success() && status.as_u16() != 202 && status.as_u16() != 204 {
            return Err(format!("HTTP status {status}"));
        }
        Ok(())
    }

    pub(super) async fn send_request(&self, id: u64, payload: &Value) -> Result<Value, String> {
        self.send_request_with_timeout(id, payload, self.default_timeout, false)
            .await
    }

    async fn send_request_with_timeout(
        &self,
        id: u64,
        payload: &Value,
        timeout: Duration,
        capture_session_id: bool,
    ) -> Result<Value, String> {
        let mut req = self
            .client
            .post(&self.url)
            .timeout(timeout)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(sid) = self.session_id.lock().await.clone() {
            req = req.header("Mcp-Session-Id", sid);
        }
        let resp = req
            .json(payload)
            .send()
            .await
            .map_err(|e| format!("MCP HTTP `{}` send failed: {e}", self.server_name))?;
        let status = resp.status();
        if capture_session_id {
            if let Some(hdr_val) = resp
                .headers()
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *self.session_id.lock().await = Some(hdr_val.to_string());
            }
        }
        let body = resp
            .text()
            .await
            .map_err(|e| format!("MCP HTTP `{}` read body failed: {e}", self.server_name))?;
        if !status.is_success() {
            let preview: String = body.chars().take(300).collect();
            return Err(format!(
                "MCP HTTP `{}` returned {status}: {preview}",
                self.server_name
            ));
        }
        parse_mcp_sse_jsonrpc_response(&body, id)
    }
}
