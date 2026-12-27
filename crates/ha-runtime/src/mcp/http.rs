//! Streamable HTTP JSON-RPC 2.0 MCP transport supporting JSON and SSE (`text/event-stream`)
//! responses, `Mcp-Session-Id` session continuity, and live SEP-3415 `events/stream` SSE streaming.

use super::stream_channel::{
    event_notification_channel, McpLiveEventStream, McpRawEventNotification,
};
use futures_util::StreamExt;
use ha_operators::mcp_op::{
    build_mcp_initialize_request, build_mcp_initialized_notification,
    classify_mcp_event_notification, parse_mcp_server_capabilities, parse_mcp_sse_jsonrpc_response,
    McpEventNotificationKind,
};
use ha_types::{McpServerCapabilitiesSummary, McpServerConfig};
use reqwest::Client;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{broadcast, Mutex};

const EVENT_STREAM_HEADERS_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct HttpMcpTransport {
    server_name: String,
    url: String,
    headers: BTreeMap<String, String>,
    client: Client,
    session_id: Mutex<Option<String>>,
    next_id: AtomicU64,
    default_timeout: Duration,
    capabilities: McpServerCapabilitiesSummary,
    list_changed_tx: broadcast::Sender<()>,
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
        let (list_changed_tx, _) = broadcast::channel(16);

        let mut transport = Self {
            server_name: server_name.to_string(),
            url,
            headers: cfg.headers.clone(),
            client,
            session_id: Mutex::new(None),
            next_id: AtomicU64::new(1),
            default_timeout,
            capabilities: McpServerCapabilitiesSummary::default(),
            list_changed_tx,
        };

        let init_id = transport.alloc_id();
        let init_req = build_mcp_initialize_request(init_id);
        let init_res = transport
            .send_request_with_timeout(init_id, &init_req, startup_timeout, true)
            .await
            .map_err(|e| format!("MCP `{server_name}` HTTP initialize failed: {e}"))?;
        transport.capabilities = parse_mcp_server_capabilities(&init_res);

        let notif = build_mcp_initialized_notification();
        if let Err(err) = transport.post_notification(&notif, startup_timeout).await {
            eprintln!("[ha-runtime][mcp] `{server_name}` initialized notification warning: {err}");
        }
        Ok(transport)
    }

    pub(super) fn capabilities(&self) -> &McpServerCapabilitiesSummary {
        &self.capabilities
    }

    pub(super) fn subscribe_list_changed(&self) -> broadcast::Receiver<()> {
        self.list_changed_tx.subscribe()
    }

    pub(super) fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn build_post(&self, payload: &Value) -> reqwest::RequestBuilder {
        let mut req = self
            .client
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(sid) = self.session_id.lock().await.clone() {
            req = req.header("Mcp-Session-Id", sid);
        }
        req.json(payload)
    }

    async fn post_notification(&self, payload: &Value, timeout: Duration) -> Result<(), String> {
        let resp = self
            .build_post(payload)
            .await
            .timeout(timeout)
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
        let resp = self
            .build_post(payload)
            .await
            .timeout(timeout)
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

    /// Opens a long-lived `events/stream` SSE connection.
    /// Timeout applies ONLY to response headers; the body streams indefinitely until EOF or cancel.
    pub(super) async fn open_event_stream(
        &self,
        id: u64,
        payload: &Value,
    ) -> Result<McpLiveEventStream, String> {
        let req = self.build_post(payload).await;
        let resp = tokio::time::timeout(EVENT_STREAM_HEADERS_TIMEOUT, req.send())
            .await
            .map_err(|_| {
                format!(
                    "MCP HTTP `{}` events/stream timed out waiting for response headers",
                    self.server_name
                )
            })?
            .map_err(|e| format!("MCP HTTP `{}` events/stream send failed: {e}", self.server_name))?;

        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let preview: String = body.chars().take(300).collect();
            return Err(format!(
                "MCP HTTP `{}` events/stream returned {status}: {preview}",
                self.server_name
            ));
        }
        if !content_type.contains("text/event-stream") {
            let body = resp.text().await.unwrap_or_default();
            let parsed = parse_mcp_sse_jsonrpc_response(&body, id)?;
            return Err(format!(
                "MCP HTTP `{}` events/stream expected text/event-stream, got `{content_type}`: {parsed}",
                self.server_name
            ));
        }

        let (sender, receiver) = event_notification_channel();
        let list_changed_tx = self.list_changed_tx.clone();
        let server_name = self.server_name.clone();
        let reader_handle = tokio::spawn(async move {
            let mut stream = resp.bytes_stream();
            let mut pending_buf = Vec::<u8>::new();
            let mut data_lines = Vec::<String>::new();

            while let Some(chunk_res) = stream.next().await {
                let chunk = match chunk_res {
                    Ok(c) => c,
                    Err(err) => {
                        eprintln!("[ha-runtime][mcp] HTTP `{server_name}` SSE chunk error: {err}");
                        break;
                    }
                };
                pending_buf.extend_from_slice(&chunk);
                while let Some(nl_pos) = pending_buf.iter().position(|&b| b == b'\n') {
                    let raw_line: Vec<u8> = pending_buf.drain(..=nl_pos).collect();
                    let line = String::from_utf8_lossy(&raw_line);
                    let trimmed_line = line.trim_end_matches(['\r', '\n']);
                    if let Some(rest) = trimmed_line.strip_prefix("data:") {
                        data_lines.push(rest.trim_start().to_string());
                    } else if trimmed_line.is_empty() && !data_lines.is_empty() {
                        let frame = data_lines.join("\n");
                        data_lines.clear();
                        let frame_trim = frame.trim();
                        if frame_trim.is_empty() || frame_trim == "[DONE]" {
                            continue;
                        }
                        if let Ok(val) = serde_json::from_str::<Value>(frame_trim) {
                            if let Some(method) = val.get("method").and_then(Value::as_str) {
                                if method.starts_with("notifications/events/") {
                                    if classify_mcp_event_notification(method)
                                        == Some(McpEventNotificationKind::ListChanged)
                                    {
                                        if list_changed_tx.send(()).is_err() {
                                            eprintln!("[mcp] list_changed receiver dropped for server notification");
                                        }
                                        continue;
                                    }
                                    let params = val.get("params").cloned().unwrap_or(Value::Null);
                                    let notif = McpRawEventNotification {
                                        method: method.to_string(),
                                        params,
                                    };
                                    if sender.send_bounded(notif, frame_trim.len()).is_err() {
                                        sender.send_terminated(
                                            "event queue backpressure limit exceeded",
                                        );
                                        return;
                                    }
                                }
                            } else if val.get("error").is_some() || val.get("result").is_some() {
                                // Server terminated stream with final JSON-RPC response/error frame.
                                sender.close();
                                return;
                            }
                        }
                    }
                }
            }
            sender.close();
        });

        let abort_handle = reader_handle.abort_handle();
        let on_drop_abort = Box::new(move || {
            abort_handle.abort();
        });
        Ok(McpLiveEventStream::new(id, receiver, Some(on_drop_abort), None))
    }
}
