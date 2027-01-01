//! Dual-version `(plugin_id, version)` Sidecar supervisor supporting both
//! `SidecarUds` and `SidecarStdio`, SemVer `plugin.handshake` Fail-Closed negotiation,
//! in-flight RPC tracking for graceful `drain_and_stop`, and RAII teardown.

use crate::util::{log_warn, now_ms};
use mini_config::{
    CompatHandshake, CompatNegotiationResult, CompatNegotiationStatus, PluginManifest,
    PluginTransport, SidecarHealthReply, SidecarRpcRequest, SidecarRpcResponse,
    KERNEL_PROTOCOL_MAJOR, KERNEL_PROTOCOL_MINOR, KERNEL_VERSION,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, Notify};
use tokio::time::{sleep, timeout, Duration};

/// Safety ceiling for a single streaming sidecar RPC (per-chunk idle timeout resets on every delta).
const STREAM_TOTAL_MAX_SECS: u64 = 1800;

/// Negotiate plugin handshake against kernel SemVer contract via `mini-operators` L0 chip.
pub fn negotiate_handshake(
    _manifest: &PluginManifest,
    handshake: &CompatHandshake,
    required_capabilities: &[String],
) -> CompatNegotiationResult {
    let cap_refs: Vec<&str> = required_capabilities.iter().map(String::as_str).collect();
    mini_operators::negotiate_compat_handshake(
        &mini_operators::DEFAULT_COMPAT_POLICY,
        handshake,
        &cap_refs,
    )
}

struct StdioPipe {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

/// Live handle to one versioned Sidecar plugin instance `(plugin_id, version)`.
pub struct SidecarInstance {
    pub plugin_id: String,
    pub version: String,
    pub manifest: PluginManifest,
    pub transport: PluginTransport,
    pub socket_path: Option<PathBuf>,
    pub compat_result: CompatNegotiationResult,
    pub started_at_ms: u64,
    next_id: AtomicU64,
    in_flight: AtomicU64,
    draining: AtomicBool,
    drained_notify: Notify,
    child: Mutex<Option<Child>>,
    stdio: Mutex<Option<StdioPipe>>,
    disposed: AtomicBool,
}

impl SidecarInstance {
    /// Spawn a Sidecar subprocess, wait for readiness, and enforce Fail-Closed `plugin.handshake`.
    pub async fn spawn_and_handshake(
        manifest: PluginManifest,
        binary_path: &Path,
        runtime_dir: &Path,
        extra_env: &BTreeMap<String, String>,
        required_caps: &[String],
    ) -> Result<Arc<Self>, String> {
        if !binary_path.is_file() {
            return Err(format!(
                "sidecar binary not found: {}",
                binary_path.display()
            ));
        }
        std::fs::create_dir_all(runtime_dir)
            .map_err(|e| format!("create sidecar dir {} failed: {e}", runtime_dir.display()))?;

        let mut cmd = Command::new(binary_path);
        cmd.args(&manifest.args)
            .env("HA_PLUGIN_VERSION", &manifest.version)
            .env("HA_PLUGIN_ID", &manifest.plugin_id)
            .envs(extra_env)
            .stderr(Stdio::inherit());

        let socket_path = match manifest.transport {
            PluginTransport::SidecarUds => {
                let sock = runtime_dir.join(format!(
                    "{}-{}-{}.sock",
                    manifest.plugin_id,
                    manifest.version,
                    std::process::id()
                ));
                if sock.exists() {
                    if let Err(err) = std::fs::remove_file(&sock) {
                        log_warn("remove stale sidecar socket", err);
                    }
                }
                cmd.arg("--socket").arg(&sock);
                cmd.stdin(Stdio::null()).stdout(Stdio::null());
                Some(sock)
            }
            PluginTransport::SidecarStdio => {
                cmd.arg("--stdio");
                cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
                None
            }
            other => {
                return Err(format!(
                    "sidecar supervisor does not support transport {other:?}"
                ));
            }
        };

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn sidecar {} failed: {e}", binary_path.display()))?;
        let stdio = match manifest.transport {
            PluginTransport::SidecarStdio => {
                let stdin = child
                    .stdin
                    .take()
                    .ok_or_else(|| "missing sidecar child stdin".to_string())?;
                let stdout = child
                    .stdout
                    .take()
                    .ok_or_else(|| "missing sidecar child stdout".to_string())?;
                Some(StdioPipe {
                    stdin,
                    stdout: BufReader::new(stdout),
                })
            }
            _ => None,
        };

        let inst = Arc::new(Self {
            plugin_id: manifest.plugin_id.clone(),
            version: manifest.version.clone(),
            transport: manifest.transport,
            manifest,
            socket_path: socket_path.clone(),
            compat_result: CompatNegotiationResult {
                compatible: false,
                status: CompatNegotiationStatus::Compatible,
                negotiated_protocol_major: KERNEL_PROTOCOL_MAJOR,
                negotiated_protocol_minor: KERNEL_PROTOCOL_MINOR,
                kernel_version: KERNEL_VERSION.to_string(),
                granted_capabilities: Vec::new(),
                missing_capabilities: Vec::new(),
                reason: None,
                extra: BTreeMap::new(),
            },
            started_at_ms: now_ms(),
            next_id: AtomicU64::new(1),
            in_flight: AtomicU64::new(0),
            draining: AtomicBool::new(false),
            drained_notify: Notify::new(),
            child: Mutex::new(Some(child)),
            stdio: Mutex::new(stdio),
            disposed: AtomicBool::new(false),
        });

        // Allow up to 15s for macOS first-exec AMFI/Gatekeeper cold scan of newly signed sidecars.
        let wait_ms = inst.manifest.health_timeout_ms.max(15_000);
        if let Some(sock) = &socket_path {
            wait_for_uds_socket(sock, Duration::from_millis(wait_ms)).await?;
        }

        // Strict SemVer handshake before allowing activation!
        let req_payload = json!({
            "kernelVersion": KERNEL_VERSION,
            "protocolMajor": KERNEL_PROTOCOL_MAJOR,
            "protocolMinor": KERNEL_PROTOCOL_MINOR,
        });
        let hs_val = match inst.call_raw("plugin.handshake", req_payload, Duration::from_millis(wait_ms)).await {
            Ok(v) => v,
            Err(err) => {
                inst.force_kill_and_cleanup().await;
                return Err(format!("sidecar handshake RPC failed: {err}"));
            }
        };

        let handshake = parse_handshake_reply(&inst.manifest, &hs_val);
        let compat = negotiate_handshake(&inst.manifest, &handshake, required_caps);
        if !compat.compatible {
            inst.force_kill_and_cleanup().await;
            return Err(format!(
                "INCOMPATIBLE_PLUGIN: {}@{} rejected ({:?}): {}",
                inst.plugin_id,
                inst.version,
                compat.status,
                compat.reason.as_deref().unwrap_or("incompatible")
            ));
        }

        // Clone into a finalized Arc with immutable compat_result.
        let mut child_guard = inst.child.lock().await;
        let child_opt = child_guard.take();
        drop(child_guard);
        let mut stdio_guard = inst.stdio.lock().await;
        let stdio_opt = stdio_guard.take();
        drop(stdio_guard);
        inst.disposed.store(true, Ordering::SeqCst);

        Ok(Arc::new(Self {
            plugin_id: inst.plugin_id.clone(),
            version: inst.version.clone(),
            manifest: inst.manifest.clone(),
            transport: inst.transport,
            socket_path: inst.socket_path.clone(),
            compat_result: compat,
            started_at_ms: inst.started_at_ms,
            next_id: AtomicU64::new(inst.next_id.load(Ordering::SeqCst)),
            in_flight: AtomicU64::new(0),
            draining: AtomicBool::new(false),
            drained_notify: Notify::new(),
            child: Mutex::new(child_opt),
            stdio: Mutex::new(stdio_opt),
            disposed: AtomicBool::new(false),
        }))
    }

    pub fn in_flight(&self) -> u64 {
        self.in_flight.load(Ordering::SeqCst)
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    /// Invoke a JSON-RPC 2.0 method on this sidecar, tracking in-flight count with RAII guard.
    pub async fn call(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        rpc_timeout: Duration,
    ) -> Result<Value, String> {
        self.call_stream(method, params, rpc_timeout, |_| {}).await
    }

    /// Invoke a JSON-RPC 2.0 method on this sidecar, invoking `on_notify` immediately for
    /// every interleaved `stream.delta` notification line before the final response arrives.
    pub async fn call_stream<F>(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        rpc_timeout: Duration,
        on_notify: F,
    ) -> Result<Value, String>
    where
        F: FnMut(Value) + Send,
    {
        if self.is_draining() && method != "plugin.health" && method != "plugin.drain" && method != "plugin.shutdown" {
            return Err(format!("sidecar {}@{} is draining", self.plugin_id, self.version));
        }
        let _guard = InFlightGuard::new(Arc::clone(self));
        self.call_raw_stream(method, params, rpc_timeout, on_notify)
            .await
    }

    async fn call_raw(&self, method: &str, params: Value, rpc_timeout: Duration) -> Result<Value, String> {
        self.call_raw_stream(method, params, rpc_timeout, |_| {}).await
    }

    async fn call_raw_stream<F>(
        &self,
        method: &str,
        params: Value,
        rpc_timeout: Duration,
        mut on_notify: F,
    ) -> Result<Value, String>
    where
        F: FnMut(Value) + Send,
    {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let req = SidecarRpcRequest::new(id, method, params);
        let mut line = serde_json::to_string(&req).map_err(|e| format!("encode rpc req: {e}"))?;
        line.push('\n');

        let total_ceiling = Duration::from_secs(STREAM_TOTAL_MAX_SECS).max(rpc_timeout);
        let resp_line = match self.transport {
            PluginTransport::SidecarUds => {
                let sock = self
                    .socket_path
                    .as_ref()
                    .ok_or_else(|| "missing sidecar UDS path".to_string())?;
                timeout(
                    total_ceiling,
                    roundtrip_uds_stream(sock, &line, rpc_timeout, &mut on_notify),
                )
                .await
                .map_err(|_| format!("sidecar UDS RPC `{method}` exceeded total ceiling"))??
            }
            PluginTransport::SidecarStdio => {
                timeout(
                    total_ceiling,
                    self.roundtrip_stdio_stream(&line, rpc_timeout, &mut on_notify),
                )
                .await
                .map_err(|_| format!("sidecar stdio RPC `{method}` exceeded total ceiling"))??
            }
            other => return Err(format!("unsupported transport: {other:?}")),
        };

        let resp: SidecarRpcResponse = serde_json::from_str(resp_line.trim())
            .map_err(|e| format!("decode rpc response for `{method}`: {e}"))?;
        if let Some(err) = resp.error {
            return Err(format_sidecar_rpc_error(err.code, &err.message));
        }
        Ok(resp.result.unwrap_or(Value::Null))
    }

    async fn roundtrip_stdio_stream<F>(
        &self,
        req_line: &str,
        idle_timeout: Duration,
        on_notify: &mut F,
    ) -> Result<String, String>
    where
        F: FnMut(Value) + Send,
    {
        let mut guard = self.stdio.lock().await;
        let pipe = guard
            .as_mut()
            .ok_or_else(|| "sidecar stdio pipe closed".to_string())?;
        timeout(idle_timeout, async {
            pipe.stdin
                .write_all(req_line.as_bytes())
                .await
                .map_err(|e| format!("stdio write failed: {e}"))?;
            pipe.stdin
                .flush()
                .await
                .map_err(|e| format!("stdio flush failed: {e}"))
        })
        .await
        .map_err(|_| "sidecar stdio write timed out".to_string())??;
        read_ndjson_until_response(&mut pipe.stdout, "stdio", idle_timeout, on_notify).await
    }

    pub async fn health(&self) -> Result<SidecarHealthReply, String> {
        let v = self
            .call_raw("plugin.health", json!({}), Duration::from_millis(self.manifest.health_timeout_ms.max(1_000)))
            .await?;
        serde_json::from_value(v).map_err(|e| format!("decode SidecarHealthReply: {e}"))
    }

    /// Graceful blue/green drain: stop accepting new RPCs, notify sidecar, wait for in-flight == 0, then stop.
    pub async fn drain_and_stop(self: &Arc<Self>, drain_timeout: Duration) -> Result<(), String> {
        self.draining.store(true, Ordering::SeqCst);
        let wait_result = timeout(drain_timeout, async {
            while self.in_flight.load(Ordering::SeqCst) > 0 {
                self.drained_notify.notified().await;
            }
        })
        .await;
        if wait_result.is_err() {
            log_warn(
                &format!("sidecar {}@{} drain timeout", self.plugin_id, self.version),
                "forcing shutdown",
            );
        }
        let drain_rpc_ms = (drain_timeout.as_millis() as u64).min(1_000);
        if let Err(err) = self
            .call_raw(
                "plugin.drain",
                json!({ "drainTimeoutMs": drain_rpc_ms, "timeoutMs": drain_rpc_ms }),
                Duration::from_millis(drain_rpc_ms + 500),
            )
            .await
        {
            log_warn("sidecar plugin.drain rpc", err);
        }
        if let Err(err) = self
            .call_raw("plugin.shutdown", json!({}), Duration::from_millis(300))
            .await
        {
            log_warn("sidecar plugin.shutdown rpc", err);
        }
        self.force_kill_and_cleanup().await;
        Ok(())
    }

    async fn force_kill_and_cleanup(&self) {
        if self.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut child_guard = self.child.lock().await;
        if let Some(mut child) = child_guard.take() {
            if let Ok(None) = child.try_wait() {
                if let Err(err) = child.kill().await {
                    log_warn("sidecar child kill", err);
                }
            }
            if let Err(err) = child.wait().await {
                log_warn("sidecar child wait", err);
            }
        }
        drop(child_guard);
        if let Some(sock) = &self.socket_path {
            if sock.exists() {
                if let Err(err) = std::fs::remove_file(sock) {
                    log_warn("sidecar unlink socket", err);
                }
            }
        }
    }
}

impl Drop for SidecarInstance {
    fn drop(&mut self) {
        if self.disposed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut guard) = self.child.try_lock() {
            if let Some(child) = guard.as_mut() {
                if let Err(err) = child.start_kill() {
                    log_warn("sidecar drop start_kill", err);
                }
            }
        }
        if let Some(sock) = &self.socket_path {
            if sock.exists() {
                if let Err(err) = std::fs::remove_file(sock) {
                    log_warn("sidecar drop unlink socket", err);
                }
            }
        }
    }
}

struct InFlightGuard {
    inst: Arc<SidecarInstance>,
}

impl InFlightGuard {
    fn new(inst: Arc<SidecarInstance>) -> Self {
        inst.in_flight.fetch_add(1, Ordering::SeqCst);
        Self { inst }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let prev = self.inst.in_flight.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            self.inst.drained_notify.notify_waiters();
        }
    }
}

async fn wait_for_uds_socket(sock: &Path, max_wait: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + max_wait;
    while tokio::time::Instant::now() < deadline {
        if sock.exists() && UnixStream::connect(sock).await.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(20)).await;
    }
    Err(format!(
        "sidecar UDS socket did not become ready within {}ms: {}",
        max_wait.as_millis(),
        sock.display()
    ))
}

async fn read_ndjson_until_response<R, F>(
    reader: &mut BufReader<R>,
    transport_label: &str,
    idle_timeout: Duration,
    on_notify: &mut F,
) -> Result<String, String>
where
    R: tokio::io::AsyncRead + Unpin,
    F: FnMut(Value) + Send,
{
    let mut buf = String::new();
    loop {
        buf.clear();
        let n = timeout(idle_timeout, reader.read_line(&mut buf))
            .await
            .map_err(|_| {
                format!(
                    "sidecar {transport_label} stream idle timeout after {}ms",
                    idle_timeout.as_millis()
                )
            })?
            .map_err(|e| format!("read {transport_label} failed: {e}"))?;
        if n == 0 {
            return Err(format!("sidecar {transport_label} closed without response"));
        }
        let trimmed = buf.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if val.get("id").is_none() {
                if val.get("method").and_then(Value::as_str) == Some("stream.delta") {
                    on_notify(val.get("params").cloned().unwrap_or(Value::Null));
                }
                continue;
            }
        }
        return Ok(buf);
    }
}

async fn roundtrip_uds_stream<F>(
    sock: &Path,
    req_line: &str,
    idle_timeout: Duration,
    on_notify: &mut F,
) -> Result<String, String>
where
    F: FnMut(Value) + Send,
{
    let rd = timeout(idle_timeout, async {
        let stream = UnixStream::connect(sock)
            .await
            .map_err(|e| format!("connect UDS {} failed: {e}", sock.display()))?;
        let (rd, mut wr) = stream.into_split();
        wr.write_all(req_line.as_bytes())
            .await
            .map_err(|e| format!("write UDS failed: {e}"))?;
        wr.flush()
            .await
            .map_err(|e| format!("flush UDS failed: {e}"))?;
        Ok::<_, String>(rd)
    })
    .await
    .map_err(|_| {
        format!(
            "sidecar UDS connect/write timed out after {}ms",
            idle_timeout.as_millis()
        )
    })??;
    let mut reader = BufReader::new(rd);
    read_ndjson_until_response(&mut reader, "UDS", idle_timeout, on_notify).await
}

/// Surface the underlying error message directly without meaningless JSON-RPC `-32603` boilerplate.
fn format_sidecar_rpc_error(code: i64, message: &str) -> String {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        format!("sidecar error {code}")
    } else {
        trimmed.to_string()
    }
}

fn parse_handshake_reply(manifest: &PluginManifest, val: &Value) -> CompatHandshake {
    if let Ok(hs) = serde_json::from_value::<CompatHandshake>(val.clone()) {
        return hs;
    }
    // Support nested `{ handshake: { ... } }` or `{ compat: { ... } }` replies from plugin-common.
    if let Some(inner) = val.get("handshake") {
        if let Ok(hs) = serde_json::from_value::<CompatHandshake>(inner.clone()) {
            return hs;
        }
    }
    let protocol_major = val
        .get("protocolMajor")
        .and_then(Value::as_u64)
        .map(|n| n as u32)
        .unwrap_or(manifest.compat.protocol_major);
    let protocol_minor = val
        .get("protocolMinor")
        .and_then(Value::as_u64)
        .map(|n| n as u32)
        .unwrap_or(manifest.compat.protocol_minor);
    let min_kernel_compat = val
        .get("minKernelCompat")
        .and_then(Value::as_str)
        .unwrap_or(&manifest.compat.min_kernel_compat)
        .to_string();
    let max_kernel_compat = val
        .get("maxKernelCompat")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| manifest.compat.max_kernel_compat.clone());
    let capability_set = val
        .get("capabilities")
        .or_else(|| val.get("capabilitySet"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_else(|| manifest.compat.capability_set.clone());
    CompatHandshake {
        plugin_id: manifest.plugin_id.clone(),
        plugin_version: manifest.version.clone(),
        kernel_version: KERNEL_VERSION.to_string(),
        protocol_major,
        protocol_minor,
        min_kernel_compat,
        max_kernel_compat,
        capability_set,
        extra: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ndjson_stream_resets_idle_timeout_on_each_delta_and_fails_on_stall() {
        let (client_rd, mut server_wr) = tokio::io::duplex(4096);
        let producer = tokio::spawn(async move {
            for i in 0..5 {
                sleep(Duration::from_millis(60)).await;
                let line = format!(
                    "{{\"jsonrpc\":\"2.0\",\"method\":\"stream.delta\",\"params\":{{\"kind\":\"text\",\"delta\":\"d{i}\"}}}}\n"
                );
                server_wr.write_all(line.as_bytes()).await.expect("write delta");
            }
            sleep(Duration::from_millis(60)).await;
            server_wr
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n")
                .await
                .expect("write final");
        });
        let mut reader = BufReader::new(client_rd);
        let mut deltas = Vec::new();
        let resp = read_ndjson_until_response(
            &mut reader,
            "duplex",
            Duration::from_millis(150),
            &mut |v| {
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    deltas.push(d.to_string());
                }
            },
        )
        .await
        .expect("active stream >300ms must succeed under 150ms per-chunk idle timeout");
        producer.await.expect("producer done");
        assert_eq!(deltas, vec!["d0", "d1", "d2", "d3", "d4"]);
        assert!(resp.contains("\"ok\":true"));

        // Stalled stream silent >150ms must fail with idle timeout.
        let (stall_rd, _stall_wr) = tokio::io::duplex(1024);
        let mut stall_reader = BufReader::new(stall_rd);
        let err = read_ndjson_until_response(
            &mut stall_reader,
            "duplex",
            Duration::from_millis(150),
            &mut |_| {},
        )
        .await
        .expect_err("stalled stream must time out");
        assert!(err.contains("idle timeout"), "unexpected error: {err}");
    }

    #[test]
    fn format_sidecar_rpc_error_strips_jsonrpc_prefix() {
        assert_eq!(
            format_sidecar_rpc_error(-32603, " HTTP request timed out after 300000ms "),
            "HTTP request timed out after 300000ms"
        );
        assert_eq!(format_sidecar_rpc_error(-32603, "   "), "sidecar error -32603");
    }
}
