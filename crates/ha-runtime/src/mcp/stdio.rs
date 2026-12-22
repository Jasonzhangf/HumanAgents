//! Stdio JSON-RPC 2.0 MCP transport with `kill_on_drop`, bounded stderr capture,
//! and strict request/response `id` matching.

use ha_operators::mcp_op::{
    build_mcp_initialize_request, build_mcp_initialized_notification, parse_mcp_jsonrpc_response,
};
use ha_types::McpServerConfig;
use serde_json::Value;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use pipeline_runtime::operators::parse_gate;

const STDERR_TAIL_CAP: usize = 2048;

struct StdioIo {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

pub(crate) struct StdioMcpTransport {
    server_name: String,
    child: Mutex<Child>,
    io: Mutex<StdioIo>,
    stderr_tail: Arc<StdMutex<String>>,
    next_id: AtomicU64,
    default_timeout: Duration,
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

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn MCP stdio server `{server_name}` ({cmd_str}): {e}"))?;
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

        let startup_timeout = Duration::from_secs(cfg.startup_timeout_secs.unwrap_or(15).max(1));
        let default_timeout = Duration::from_secs(cfg.tool_timeout_secs.unwrap_or(60).max(1));

        let transport = Self {
            server_name: server_name.to_string(),
            child: Mutex::new(child),
            io: Mutex::new(StdioIo {
                stdin,
                stdout: BufReader::new(stdout),
            }),
            stderr_tail,
            next_id: AtomicU64::new(1),
            default_timeout,
        };

        let init_id = transport.alloc_id();
        let init_req = build_mcp_initialize_request(init_id);
        transport
            .send_request_with_timeout(init_id, &init_req, startup_timeout)
            .await
            .map_err(|e| format!("MCP `{server_name}` initialize failed: {e}"))?;
        let notif = build_mcp_initialized_notification();
        transport.send_notification(&notif).await?;
        Ok(transport)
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

    async fn send_notification(&self, payload: &Value) -> Result<(), String> {
        let line = serde_json::to_string(payload)
            .map_err(|e| format!("serialize MCP notification failed: {e}"))?;
        let mut io = self.io.lock().await;
        io.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("MCP `{}` write notification failed: {e}{}", self.server_name, self.stderr_snippet()))?;
        io.stdin
            .write_all(b"\n")
            .await
            .map_err(|e| format!("MCP `{}` write newline failed: {e}", self.server_name))?;
        io.stdin
            .flush()
            .await
            .map_err(|e| format!("MCP `{}` flush notification failed: {e}", self.server_name))?;
        Ok(())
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
        let line = serde_json::to_string(payload)
            .map_err(|e| format!("serialize MCP request failed: {e}"))?;
        let server_name = self.server_name.clone();
        let res = tokio::time::timeout(timeout, async {
            let mut io = self.io.lock().await;
            io.stdin
                .write_all(line.as_bytes())
                .await
                .map_err(|e| format!("write request failed: {e}"))?;
            io.stdin
                .write_all(b"\n")
                .await
                .map_err(|e| format!("write newline failed: {e}"))?;
            io.stdin
                .flush()
                .await
                .map_err(|e| format!("flush request failed: {e}"))?;

            let mut buf = String::new();
            loop {
                buf.clear();
                let n = io
                    .stdout
                    .read_line(&mut buf)
                    .await
                    .map_err(|e| format!("read stdout failed: {e}"))?;
                if n == 0 {
                    return Err(format!("MCP stdio server `{server_name}` closed stdout"));
                }
                let trimmed = buf.trim();
                if trimmed.is_empty() || !trimmed.starts_with('{') {
                    // Ignore blank lines or non-JSON diagnostic chatter on stdout.
                    continue;
                }
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    if parsed.get("id").and_then(Value::as_u64) == Some(id) {
                        return parse_mcp_jsonrpc_response(trimmed);
                    }
                    // Skip asynchronous notifications or unrelated ids.
                }
            }
        })
        .await;

        match res {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(e)) => Err(format!("{e}{}", self.stderr_snippet())),
            Err(_) => Err(format!(
                "MCP stdio server `{}` timed out after {}s{}",
                self.server_name,
                timeout.as_secs(),
                self.stderr_snippet()
            )),
        }
    }
}
