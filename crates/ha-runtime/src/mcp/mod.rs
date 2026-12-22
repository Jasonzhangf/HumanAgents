//! Lazy pooled MCP client manager owning stdio & Streamable HTTP sessions.
//!
//! Strict KV-cache invariant:
//! - Sessions are NEVER eagerly spawned during prompt assembly or boot.
//! - Config edits (transport/config equality mismatch) invalidate only that server's pooled session.
//! - All secret `env` / `headers` values are redacted from `McpServerRuntimeStatus`.

mod http;
pub(crate) mod stdio;

use ha_config::load_effective_mcp_servers;
use ha_operators::mcp_op::{
    build_mcp_resources_list_request, build_mcp_resources_read_request,
    build_mcp_tools_call_request, build_mcp_tools_list_request, evaluate_mcp_tool_call_admission,
    evaluate_mcp_transport_admission, format_mcp_tool_call_result,
    parse_and_canonicalize_mcp_resources, parse_and_canonicalize_mcp_tools,
    DEFAULT_MCP_TOOL_OUTPUT_MAX_CHARS,
};
use ha_types::{
    McpResourceInfo, McpServerConfig, McpServerRuntimeStatus, McpToolInfo, McpTransportKind,
    ResolvedMcpServerConfig,
};
use http::HttpMcpTransport;
use reqwest::Client;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use stdio::StdioMcpTransport;
use tokio::sync::Mutex;

enum McpSessionTransport {
    Stdio(Arc<StdioMcpTransport>),
    Http(Arc<HttpMcpTransport>),
}

impl McpSessionTransport {
    fn alloc_id(&self) -> u64 {
        match self {
            Self::Stdio(t) => t.alloc_id(),
            Self::Http(t) => t.alloc_id(),
        }
    }

    async fn is_alive(&self) -> bool {
        match self {
            Self::Stdio(t) => t.is_alive().await,
            Self::Http(_) => true,
        }
    }

    async fn send_request(&self, id: u64, payload: &Value) -> Result<Value, String> {
        match self {
            Self::Stdio(t) => t.send_request(id, payload).await,
            Self::Http(t) => t.send_request(id, payload).await,
        }
    }
}

struct McpServerSession {
    transport_kind: McpTransportKind,
    config: McpServerConfig,
    transport: McpSessionTransport,
    cached_tools: Mutex<Option<Vec<McpToolInfo>>>,
    last_error: Mutex<Option<String>>,
}

pub struct McpClientManager {
    data_root: PathBuf,
    mcp_sources: Vec<String>,
    http_client: Client,
    sessions: Mutex<HashMap<String, Arc<McpServerSession>>>,
    last_errors: Mutex<HashMap<String, String>>,
}

impl McpClientManager {
    pub fn new(data_root: PathBuf, mcp_sources: Vec<String>, http_client: Client) -> Self {
        Self {
            data_root,
            mcp_sources,
            http_client,
            sessions: Mutex::new(HashMap::new()),
            last_errors: Mutex::new(HashMap::new()),
        }
    }

    fn resolve_server(
        &self,
        workspace_cwd: Option<&str>,
        server_name: &str,
    ) -> Result<ResolvedMcpServerConfig, String> {
        let ws_path = workspace_cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Path::new);
        let servers = load_effective_mcp_servers(&self.data_root, ws_path, &self.mcp_sources);
        servers
            .get(server_name.trim())
            .cloned()
            .ok_or_else(|| format!("MCP server `{}` is not configured", server_name.trim()))
    }

    async fn get_or_connect(
        &self,
        resolved: &ResolvedMcpServerConfig,
    ) -> Result<Arc<McpServerSession>, String> {
        if !resolved.effective_enabled {
            return Err(format!("MCP server `{}` is disabled", resolved.name));
        }

        // Fast path: reuse healthy session when transport and config match exactly.
        if let Some(existing) = self.sessions.lock().await.get(&resolved.name).cloned() {
            if existing.transport_kind == resolved.transport
                && existing.config == resolved.config
                && existing.transport.is_alive().await
            {
                return Ok(existing);
            }
        }

        // Validate transport via table-driven operator before spawning/connecting.
        let has_cmd = resolved
            .config
            .command
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        let has_url = resolved
            .config
            .url
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        let transport_kind =
            evaluate_mcp_transport_admission(resolved.config.transport, has_cmd, has_url)?;

        let transport_res = match transport_kind {
            McpTransportKind::Stdio => StdioMcpTransport::connect(&resolved.name, &resolved.config)
                .await
                .map(|t| McpSessionTransport::Stdio(Arc::new(t))),
            McpTransportKind::StreamableHttp => {
                HttpMcpTransport::connect(&resolved.name, &resolved.config, self.http_client.clone())
                    .await
                    .map(|t| McpSessionTransport::Http(Arc::new(t)))
            }
        };

        let transport = match transport_res {
            Ok(t) => t,
            Err(err) => {
                self.last_errors
                    .lock()
                    .await
                    .insert(resolved.name.clone(), err.clone());
                return Err(err);
            }
        };

        let session = Arc::new(McpServerSession {
            transport_kind: resolved.transport,
            config: resolved.config.clone(),
            transport,
            cached_tools: Mutex::new(None),
            last_error: Mutex::new(None),
        });
        self.sessions
            .lock()
            .await
            .insert(resolved.name.clone(), Arc::clone(&session));
        self.last_errors.lock().await.remove(&resolved.name);
        Ok(session)
    }

    pub async fn invalidate_server(&self, server_name: &str) {
        let key = server_name.trim();
        self.sessions.lock().await.remove(key);
        self.last_errors.lock().await.remove(key);
    }

    pub async fn list_servers(&self, workspace_cwd: Option<&str>) -> Vec<McpServerRuntimeStatus> {
        let ws_path = workspace_cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Path::new);
        let configured = load_effective_mcp_servers(&self.data_root, ws_path, &self.mcp_sources);
        let sessions_snapshot = self.sessions.lock().await.clone();
        let errors_snapshot = self.last_errors.lock().await.clone();

        let mut out = Vec::with_capacity(configured.len());
        for (name, srv) in configured {
            let (connected, cached_tool_count, session_err) =
                if let Some(sess) = sessions_snapshot.get(&name) {
                    let alive = sess.transport.is_alive().await;
                    let tool_count = sess.cached_tools.lock().await.as_ref().map(|v| v.len());
                    let err = sess.last_error.lock().await.clone();
                    (alive, tool_count, err)
                } else {
                    (false, None, None)
                };
            let last_error = session_err.or_else(|| errors_snapshot.get(&name).cloned());
            out.push(McpServerRuntimeStatus {
                name,
                scope: srv.scope,
                transport: srv.transport,
                enabled: srv.effective_enabled,
                connected,
                cached_tool_count,
                last_error,
                source_path: Some(srv.source_path),
                description: srv.config.resolved_description(),
                command: srv.config.command,
                url: srv.config.url,
                env_keys: srv.config.env.keys().cloned().collect(),
                header_keys: srv.config.headers.keys().cloned().collect(),
            });
        }
        out
    }

    pub async fn list_tools(
        &self,
        workspace_cwd: Option<&str>,
        server_name: &str,
        refresh: bool,
    ) -> Result<Vec<McpToolInfo>, String> {
        let resolved = self.resolve_server(workspace_cwd, server_name)?;
        let session = self.get_or_connect(&resolved).await?;
        if !refresh {
            if let Some(cached) = session.cached_tools.lock().await.clone() {
                return Ok(cached);
            }
        }
        let id = session.transport.alloc_id();
        let req = build_mcp_tools_list_request(id, None);
        let result = match session.transport.send_request(id, &req).await {
            Ok(v) => v,
            Err(err) => {
                *session.last_error.lock().await = Some(err.clone());
                self.last_errors
                    .lock()
                    .await
                    .insert(resolved.name.clone(), err.clone());
                return Err(err);
            }
        };
        let tools = parse_and_canonicalize_mcp_tools(&result, &resolved.config.disabled_tools);
        *session.cached_tools.lock().await = Some(tools.clone());
        *session.last_error.lock().await = None;
        self.last_errors.lock().await.remove(&resolved.name);
        Ok(tools)
    }

    pub async fn call_tool(
        &self,
        workspace_cwd: Option<&str>,
        server_name: &str,
        tool_name: &str,
        arguments: &Value,
        is_readonly_role: bool,
    ) -> Result<(bool, String), String> {
        let resolved = self.resolve_server(workspace_cwd, server_name)?;
        let clean_tool = tool_name.trim();
        if clean_tool.is_empty() {
            return Err("MCP tool name must not be empty".to_string());
        }

        let tool_disabled = resolved
            .config
            .disabled_tools
            .iter()
            .any(|t| t == clean_tool);
        let mut tool_is_readonly_allowed = resolved
            .config
            .readonly_tools
            .iter()
            .any(|t| t == clean_tool);

        if resolved.effective_enabled && !tool_disabled && is_readonly_role && !tool_is_readonly_allowed {
            let tools = self.list_tools(workspace_cwd, &resolved.name, false).await?;
            tool_is_readonly_allowed = tools
                .iter()
                .find(|t| t.name == clean_tool)
                .and_then(|t| t.read_only_hint)
                .unwrap_or(false);
        }

        evaluate_mcp_tool_call_admission(
            resolved.effective_enabled,
            tool_disabled,
            is_readonly_role,
            tool_is_readonly_allowed,
        )?;

        let session = self.get_or_connect(&resolved).await?;
        let id = session.transport.alloc_id();
        let req = build_mcp_tools_call_request(id, clean_tool, arguments);
        let result = match session.transport.send_request(id, &req).await {
            Ok(v) => v,
            Err(err) => {
                *session.last_error.lock().await = Some(err.clone());
                self.last_errors
                    .lock()
                    .await
                    .insert(resolved.name.clone(), err.clone());
                return Err(err);
            }
        };
        *session.last_error.lock().await = None;
        self.last_errors.lock().await.remove(&resolved.name);
        Ok(format_mcp_tool_call_result(
            &result,
            DEFAULT_MCP_TOOL_OUTPUT_MAX_CHARS,
        ))
    }

    pub async fn list_resources(
        &self,
        workspace_cwd: Option<&str>,
        server_name: &str,
    ) -> Result<Vec<McpResourceInfo>, String> {
        let resolved = self.resolve_server(workspace_cwd, server_name)?;
        let session = self.get_or_connect(&resolved).await?;
        let id = session.transport.alloc_id();
        let req = build_mcp_resources_list_request(id, None);
        let result = session.transport.send_request(id, &req).await?;
        Ok(parse_and_canonicalize_mcp_resources(&result))
    }

    pub async fn read_resource(
        &self,
        workspace_cwd: Option<&str>,
        server_name: &str,
        uri: &str,
    ) -> Result<Value, String> {
        let resolved = self.resolve_server(workspace_cwd, server_name)?;
        let clean_uri = uri.trim();
        if clean_uri.is_empty() {
            return Err("MCP resource `uri` must not be empty".to_string());
        }
        let session = self.get_or_connect(&resolved).await?;
        let id = session.transport.alloc_id();
        let req = build_mcp_resources_read_request(id, clean_uri);
        session.transport.send_request(id, &req).await
    }

    pub async fn probe_server(
        &self,
        workspace_cwd: Option<&str>,
        server_name: &str,
    ) -> Result<(McpServerRuntimeStatus, Vec<McpToolInfo>), String> {
        self.invalidate_server(server_name).await;
        let tools = self.list_tools(workspace_cwd, server_name, true).await?;
        let status = self
            .list_servers(workspace_cwd)
            .await
            .into_iter()
            .find(|s| s.name == server_name.trim())
            .ok_or_else(|| format!("MCP server `{}` not found after probe", server_name.trim()))?;
        Ok((status, tools))
    }
}
