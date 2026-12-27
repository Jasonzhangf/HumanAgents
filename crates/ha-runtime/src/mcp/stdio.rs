//! Stdio JSON-RPC 2.0 MCP transport with `kill_on_drop`, bounded stderr capture,
//! background stdout demultiplexing, strict request/response `id` matching,
//! and SEP-3415 `notifications/events/*` routing.

use super::stream_channel::{
    event_notification_channel, EventNotificationSender, McpLiveEventStream,
    McpRawEventNotification,
};
use ha_operators::mcp_op::{
    build_mcp_cancelled_notification, build_mcp_initialize_request,
    build_mcp_initialized_notification, classify_mcp_event_notification,
    extract_mcp_subscription_id_meta, parse_mcp_jsonrpc_response, parse_mcp_server_capabilities,
    McpEventNotificationKind,
};
use ha_types::{McpServerCapabilitiesSummary, McpServerConfig};
use pipeline_runtime::operators::parse_gate;
use serde_json::Value;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{broadcast, oneshot, Mutex};

const STDERR_TAIL_CAP: usize = 2048;

pub(crate) struct StdioMcpTransport {
    server_name: String,
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    pending_requests: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>,
    event_routes: Arc<Mutex<HashMap<u64, EventNotificationSender>>>,
    list_changed_tx: broadcast::Sender<()>,
    reader_task: tokio::task::JoinHandle<()>,
    stderr_tail: Arc<StdMutex<String>>,
    next_id: AtomicU64,
    default_timeout: Duration,
    capabilities: McpServerCapabilitiesSummary,
}

impl Drop for StdioMcpTransport {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

impl StdioMcpTransport {
    pub(crate) async fn connect(server_name: &str, cfg: &McpServerConfig) -> Result<Self, String> {
        let cmd_str = cfg
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("MCP stdio server `{server_name}` missing `command`"))?;

        let mut cmd = Command::new(cmd_str);
        cmd.args(&cfg.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(cwd) = parse_gate::first_non_empty(&[cfg.cwd.as_deref()]) {
            cmd.current_dir(cwd);
        }
        for var_name in &cfg.env_vars {
            let trimmed = var_name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = std::env::var(trimmed) {
                cmd.env(trimmed, val);
            }
        }
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().map_err(|e| {
            format!("failed to spawn MCP stdio server `{server_name}` ({cmd_str}): {e}")
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("MCP stdio server `{server_name}` stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("MCP stdio server `{server_name}` stdout unavailable"))?;
        let stderr = child.stderr.take();

        let stderr_tail = Arc::new(StdMutex::new(String::new()));
        if let Some(err_pipe) = stderr {
            let tail_ref = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_pipe);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut buf) = tail_ref.lock() {
                        buf.push_str(&line);
                        if buf.len() > STDERR_TAIL_CAP {
                            let drop_len = buf.len() - STDERR_TAIL_CAP;
                            let mut cut = drop_len;
                            while !buf.is_char_boundary(cut) && cut < buf.len() {
                                cut += 1;
                            }
                            buf.drain(..cut);
                        }
                    }
                    line.clear();
                }
            });
        }

        let pending_requests: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let event_routes: Arc<Mutex<HashMap<u64, EventNotificationSender>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (list_changed_tx, _) = broadcast::channel(16);

        let reader_pending = Arc::clone(&pending_requests);
        let reader_routes = Arc::clone(&event_routes);
        let reader_list_changed = list_changed_tx.clone();
        let reader_server = server_name.to_string();
        let reader_stderr = Arc::clone(&stderr_tail);
        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = String::new();
            let close_reason = loop {
                buf.clear();
                match reader.read_line(&mut buf).await {
                    Ok(0) => break format!("MCP stdio server `{reader_server}` closed stdout"),
                    Ok(_) => {}
                    Err(e) => break format!("read stdout failed: {e}"),
                }
                let trimmed = buf.trim();
                if trimmed.is_empty() || !trimmed.starts_with('{') {
                    continue;
                }
                let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(resp_id) = parsed.get("id").and_then(Value::as_u64) {
                    // Response frame terminates any matching event stream route and resolves pending RPC.
                    if let Some(route) = reader_routes.lock().await.remove(&resp_id) {
                        route.close();
                    }
                    if let Some(tx) = reader_pending.lock().await.remove(&resp_id) {
                        if tx.send(parse_mcp_jsonrpc_response(trimmed)).is_err() {
                            eprintln!("[mcp] pending RPC receiver dropped for response id={resp_id}");
                        }
                    }
                    continue;
                }
                let Some(method) = parsed.get("method").and_then(Value::as_str) else {
                    continue;
                };
                if !method.starts_with("notifications/events/") {
                    continue;
                }
                if classify_mcp_event_notification(method)
                    == Some(McpEventNotificationKind::ListChanged)
                {
                    if reader_list_changed.send(()).is_err() {
                        eprintln!("[mcp] list_changed receiver dropped");
                    }
                    continue;
                }
                let params = parsed.get("params").cloned().unwrap_or(Value::Null);
                let Some(sub_id) = extract_mcp_subscription_id_meta(&params) else {
                    continue;
                };
                let route_opt = reader_routes.lock().await.get(&sub_id).cloned();
                if let Some(route) = route_opt {
                    let notif = McpRawEventNotification {
                        method: method.to_string(),
                        params,
                    };
                    if route.send_bounded(notif, trimmed.len()).is_err() {
                        if let Some(removed) = reader_routes.lock().await.remove(&sub_id) {
                            removed.send_terminated("event queue backpressure limit exceeded");
                        }
                    }
                }
            };

            let stderr_suffix = reader_stderr
                .lock()
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(|s| format!(" (stderr: {s})"))
                .unwrap_or_default();
            let err_msg = format!("{close_reason}{stderr_suffix}");
            let mut pending = reader_pending.lock().await;
            for (_, tx) in pending.drain() {
                if tx.send(Err(err_msg.clone())).is_err() {
                    eprintln!("[mcp] pending RPC receiver dropped while failing pending requests");
                }
            }
            drop(pending);
            let mut routes = reader_routes.lock().await;
            for (_, route) in routes.drain() {
                route.close();
            }
        });

        let startup_timeout = Duration::from_secs(cfg.startup_timeout_secs.unwrap_or(15).max(1));
        let default_timeout = Duration::from_secs(cfg.tool_timeout_secs.unwrap_or(60).max(1));

        let mut transport = Self {
            server_name: server_name.to_string(),
            child: Mutex::new(child),
            stdin: Arc::new(Mutex::new(stdin)),
            pending_requests,
            event_routes,
            list_changed_tx,
            reader_task,
            stderr_tail,
            next_id: AtomicU64::new(1),
            default_timeout,
            capabilities: McpServerCapabilitiesSummary::default(),
        };

        let init_id = transport.alloc_id();
        let init_req = build_mcp_initialize_request(init_id);
        let init_res = transport
            .send_request_with_timeout(init_id, &init_req, startup_timeout)
            .await
            .map_err(|e| format!("MCP `{server_name}` initialize failed: {e}"))?;
        transport.capabilities = parse_mcp_server_capabilities(&init_res);
        let notif = build_mcp_initialized_notification();
        transport.send_notification(&notif).await?;
        Ok(transport)
    }

    pub(crate) fn capabilities(&self) -> &McpServerCapabilitiesSummary {
        &self.capabilities
    }

    pub(crate) fn subscribe_list_changed(&self) -> broadcast::Receiver<()> {
        self.list_changed_tx.subscribe()
    }

    pub(crate) fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) async fn is_alive(&self) -> bool {
        let mut child = self.child.lock().await;
        matches!(child.try_wait(), Ok(None))
    }

    fn stderr_snippet(&self) -> String {
        self.stderr_tail
            .lock()
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| format!(" (stderr: {s})"))
            .unwrap_or_default()
    }

    async fn write_frame(stdin: &Mutex<ChildStdin>, payload: &Value) -> Result<(), String> {
        let line = serde_json::to_string(payload)
            .map_err(|e| format!("serialize MCP JSON-RPC payload failed: {e}"))?;
        let mut guard = stdin.lock().await;
        guard
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("write payload failed: {e}"))?;
        guard
            .write_all(b"\n")
            .await
            .map_err(|e| format!("write newline failed: {e}"))?;
        guard
            .flush()
            .await
            .map_err(|e| format!("flush payload failed: {e}"))?;
        Ok(())
    }

    async fn send_notification(&self, payload: &Value) -> Result<(), String> {
        Self::write_frame(&self.stdin, payload)
            .await
            .map_err(|e| format!("MCP `{}` notification failed: {e}{}", self.server_name, self.stderr_snippet()))
    }

    pub(crate) async fn send_request(&self, id: u64, payload: &Value) -> Result<Value, String> {
        self.send_request_with_timeout(id, payload, self.default_timeout)
            .await
    }

    async fn send_request_with_timeout(
        &self,
        id: u64,
        payload: &Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        self.pending_requests.lock().await.insert(id, tx);
        if let Err(err) = Self::write_frame(&self.stdin, payload).await {
            self.pending_requests.lock().await.remove(&id);
            return Err(format!("MCP `{}` write request failed: {err}{}", self.server_name, self.stderr_snippet()));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(e))) => Err(format!("{e}{}", self.stderr_snippet())),
            Ok(Err(_)) => Err(format!(
                "MCP stdio server `{}` dropped response channel{}",
                self.server_name,
                self.stderr_snippet()
            )),
            Err(_) => {
                self.pending_requests.lock().await.remove(&id);
                Err(format!(
                    "MCP stdio server `{}` timed out after {}s{}",
                    self.server_name,
                    timeout.as_secs(),
                    self.stderr_snippet()
                ))
            }
        }
    }

    pub(crate) async fn open_event_stream(
        &self,
        id: u64,
        payload: &Value,
    ) -> Result<McpLiveEventStream, String> {
        let (sender, receiver) = event_notification_channel();
        // Register route BEFORE writing request so immediate notifications are never lost.
        self.event_routes.lock().await.insert(id, sender.clone());
        if let Err(err) = Self::write_frame(&self.stdin, payload).await {
            self.event_routes.lock().await.remove(&id);
            sender.close();
            return Err(format!(
                "MCP `{}` open events/stream failed: {err}{}",
                self.server_name,
                self.stderr_snippet()
            ));
        }

        let routes_cancel = Arc::clone(&self.event_routes);
        let stdin_cancel = Arc::clone(&self.stdin);
        let cancel_hook = Box::new(move || {
            Box::pin(async move {
                if let Some(route) = routes_cancel.lock().await.remove(&id) {
                    route.close();
                }
                let notif = build_mcp_cancelled_notification(id, Some("event subscription closed"));
                if let Err(err) = Self::write_frame(&stdin_cancel, &notif).await {
                    eprintln!("[ha-runtime][mcp] stdio cancel notification warning: {err}");
                }
            }) as std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>
        });

        Ok(McpLiveEventStream::new(id, receiver, None, Some(cancel_hook)))
    }
}
