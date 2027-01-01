//! Single shared Sidecar JSON-RPC 2.0 server runtime for all `mini-daemon` Sidecar plugins.
//!
//! Provides newline-delimited JSON-RPC 2.0 framing over Unix Domain Socket (UDS) or stdio,
//! built-in SemVer `plugin.handshake`, `plugin.health`, `plugin.describe`, `plugin.drain`,
//! and `plugin.shutdown` lifecycle handlers, RAII in-flight request tracking, and graceful drain.
//!
//! No plugin crate may duplicate UDS/stdio transport loops; every Sidecar binary implements
//! [`SidecarService`] and calls [`run_sidecar_server`].

pub mod helpers;
pub use helpers::*;

use mini_config::{
    CompatHandshake, CompatManifest, CompatNegotiationResult, CompatNegotiationStatus, PluginKind,
    PluginRiskTier, SemVer, SidecarHandlerMeta, SidecarHealthReply, SidecarRpcRequest,
    SidecarRpcResponse, DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS, JSONRPC_ERR_INTERNAL,
    JSONRPC_ERR_INVALID_PARAMS, JSONRPC_ERR_METHOD_NOT_FOUND, JSONRPC_ERR_PARSE,
    KERNEL_PROTOCOL_MAJOR, KERNEL_PROTOCOL_MINOR, KERNEL_VERSION, PLUGIN_PROTOCOL_VERSION,
    SIDECAR_RPC_ERR_DRAINING,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{mpsc, Notify};
use tokio::time::{sleep, timeout, Duration};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Structured error returned by a plugin method implementation.
#[derive(Debug, Clone, thiserror::Error)]
#[error("rpc error {code}: {message}")]
pub struct RpcServiceError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcServiceError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(JSONRPC_ERR_INVALID_PARAMS, message)
    }

    pub fn method_not_found(plugin_id: &str, method: &str) -> Self {
        Self::new(
            JSONRPC_ERR_METHOD_NOT_FOUND,
            format!("unknown {plugin_id} method: {method}"),
        )
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(JSONRPC_ERR_INTERNAL, message)
    }
}

/// Resolve plugin version, honoring `HA_PLUGIN_VERSION` for deterministic blue/green testing.
pub fn resolve_plugin_version(default_version: &str) -> String {
    std::env::var("HA_PLUGIN_VERSION")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default_version.to_string())
}

/// Build standard plugin metadata honoring `HA_PLUGIN_VERSION` and optional compat env overrides.
pub fn build_meta(
    plugin_id: impl Into<String>,
    default_version: &str,
    kind: PluginKind,
    risk_tier: PluginRiskTier,
    capabilities: Vec<&str>,
    methods: Vec<&str>,
) -> SidecarHandlerMeta {
    let protocol_major = std::env::var("HA_PLUGIN_PROTOCOL_MAJOR")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(KERNEL_PROTOCOL_MAJOR);
    let protocol_minor = std::env::var("HA_PLUGIN_PROTOCOL_MINOR")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .unwrap_or(KERNEL_PROTOCOL_MINOR);
    let min_kernel_compat = std::env::var("HA_PLUGIN_MIN_KERNEL_COMPAT")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| KERNEL_VERSION.to_string());
    let max_kernel_compat = std::env::var("HA_PLUGIN_MAX_KERNEL_COMPAT")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());

    let caps: Vec<String> = capabilities.into_iter().map(str::to_string).collect();
    let method_list: Vec<String> = methods.into_iter().map(str::to_string).collect();

    SidecarHandlerMeta {
        plugin_id: plugin_id.into(),
        version: resolve_plugin_version(default_version),
        kind,
        risk_tier,
        compat: CompatManifest {
            protocol_major,
            protocol_minor,
            min_kernel_compat,
            max_kernel_compat,
            capability_set: caps,
            extra: BTreeMap::new(),
        },
        methods: method_list,
        extra: BTreeMap::new(),
    }
}

/// Resolve simulated delay (ms) from RPC params (`delayMs`/`slowRpcMs`) or env `HA_PLUGIN_SLOW_RPC_MS`.
pub fn resolve_delay_ms(params: &Value, extra_env_key: Option<&str>) -> u64 {
    let from_params = params
        .get("delayMs")
        .or_else(|| params.get("slowRpcMs"))
        .and_then(Value::as_u64);
    if let Some(ms) = from_params {
        return ms;
    }
    if let Some(key) = extra_env_key {
        if let Some(ms) = std::env::var(key)
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            return ms;
        }
    }
    std::env::var("HA_PLUGIN_SLOW_RPC_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// Transport selection parsed from CLI args or environment variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarTransportConfig {
    Stdio,
    Uds(PathBuf),
}

impl SidecarTransportConfig {
    /// Parse `--socket <path>` / `--uds <path>` / `--stdio` from argv, falling back to `MINI_PLUGIN_UDS` or stdio.
    pub fn from_env_and_args() -> Self {
        let args: Vec<String> = std::env::args().collect();
        Self::from_args_iter(args.iter().skip(1).map(String::as_str))
    }

    pub fn from_args_iter<'a>(args: impl IntoIterator<Item = &'a str>) -> Self {
        let items: Vec<&str> = args.into_iter().collect();
        let mut idx = 0;
        while idx < items.len() {
            let arg = items[idx];
            if arg == "--uds" || arg == "--socket" {
                if let Some(path) = items.get(idx + 1) {
                    return Self::Uds(PathBuf::from(path));
                }
            }
            if let Some(path) = arg
                .strip_prefix("--uds=")
                .or_else(|| arg.strip_prefix("--socket="))
            {
                if !path.trim().is_empty() {
                    return Self::Uds(PathBuf::from(path.trim()));
                }
            }
            if arg == "--stdio" {
                return Self::Stdio;
            }
            idx += 1;
        }
        if let Ok(path) = std::env::var("MINI_PLUGIN_UDS") {
            let trimmed = path.trim();
            if !trimmed.is_empty() {
                return Self::Uds(PathBuf::from(trimmed));
            }
        }
        Self::Stdio
    }
}

/// Shared graceful-drain & in-flight request coordinator.
#[derive(Debug, Default)]
pub struct DrainController {
    draining: AtomicBool,
    in_flight: AtomicU64,
    drained_notify: Notify,
    shutdown_notify: Notify,
}

impl DrainController {
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    pub fn in_flight(&self) -> u64 {
        self.in_flight.load(Ordering::Acquire)
    }

    pub fn begin_drain(&self) {
        self.draining.store(true, Ordering::Release);
        if self.in_flight() == 0 {
            self.drained_notify.notify_waiters();
        }
    }

    pub fn trigger_shutdown(&self) {
        self.begin_drain();
        self.shutdown_notify.notify_waiters();
    }

    pub async fn wait_drained(&self, max_wait_ms: u64) -> bool {
        if self.in_flight() == 0 {
            return true;
        }
        let fut = async {
            while self.in_flight() > 0 {
                self.drained_notify.notified().await;
            }
        };
        timeout(Duration::from_millis(max_wait_ms), fut)
            .await
            .is_ok()
    }

    pub async fn wait_shutdown(&self) {
        self.shutdown_notify.notified().await;
    }

    fn acquire(self: &Arc<Self>) -> InFlightGuard {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        InFlightGuard {
            ctrl: Arc::clone(self),
        }
    }
}

struct InFlightGuard {
    ctrl: Arc<DrainController>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let prev = self.ctrl.in_flight.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 && self.ctrl.is_draining() {
            self.ctrl.drained_notify.notify_waiters();
        }
    }
}

/// Runtime context passed into plugin method handlers.
#[derive(Clone)]
pub struct SidecarCallContext {
    pub rehearsal_mode: Option<String>,
    pub drain: Arc<DrainController>,
}

tokio::task_local! {
    static STREAM_NOTIFY_TX: mpsc::UnboundedSender<Value>;
}

/// Run an async future with an active `stream.delta` notification channel (used by the
/// Sidecar server loop and streaming unit tests).
pub async fn with_stream_notifier<F, R>(tx: mpsc::UnboundedSender<Value>, fut: F) -> R
where
    F: Future<Output = R>,
{
    STREAM_NOTIFY_TX.scope(tx, fut).await
}

/// Emit an incremental `stream.delta` NDJSON notification on the active Sidecar connection
/// before the final JSON-RPC response line is written. No-op when called outside a streaming
/// server scope.
pub fn emit_stream_delta(params: Value) {
    match STREAM_NOTIFY_TX.try_with(|tx| {
        if let Err(err) = tx.send(params) {
            eprintln!("[plugin-common] stream.delta channel closed: {err}");
        }
    }) {
        Ok(()) => {}
        Err(access_err) => {
            // Normal outside a live streaming RPC scope (e.g. direct unit test calls).
            let _outside_scope = access_err;
        }
    }
}

impl SidecarCallContext {
    /// Convenience alias for [`emit_stream_delta`].
    pub fn emit_stream_delta(&self, params: Value) {
        emit_stream_delta(params);
    }
}

/// Trait implemented by every `mini-daemon` Sidecar plugin.
pub trait SidecarService: Send + Sync + 'static {
    fn meta(&self) -> SidecarHandlerMeta;

    fn handle<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        ctx: &'a SidecarCallContext,
    ) -> BoxFuture<'a, Result<Value, RpcServiceError>>;
}

/// Zero-boilerplate adapter wrapping metadata + a pure async handler closure.
pub struct FnSidecarService<F> {
    meta: SidecarHandlerMeta,
    handler: F,
}

impl<F> FnSidecarService<F>
where
    F: for<'a> Fn(
            &'a str,
            Value,
            &'a SidecarCallContext,
        ) -> BoxFuture<'a, Result<Value, RpcServiceError>>
        + Send
        + Sync
        + 'static,
{
    pub fn new(meta: SidecarHandlerMeta, handler: F) -> Arc<Self> {
        Arc::new(Self { meta, handler })
    }
}

impl<F> SidecarService for FnSidecarService<F>
where
    F: for<'a> Fn(
            &'a str,
            Value,
            &'a SidecarCallContext,
        ) -> BoxFuture<'a, Result<Value, RpcServiceError>>
        + Send
        + Sync
        + 'static,
{
    fn meta(&self) -> SidecarHandlerMeta {
        self.meta.clone()
    }

    fn handle<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        ctx: &'a SidecarCallContext,
    ) -> BoxFuture<'a, Result<Value, RpcServiceError>> {
        (self.handler)(method, params, ctx)
    }
}

/// Evaluate SemVer protocol and kernel compatibility for `plugin.handshake`.
pub fn evaluate_handshake(
    meta: &SidecarHandlerMeta,
    req: &CompatHandshake,
) -> CompatNegotiationResult {
    let plugin_min = SemVer::parse(&meta.compat.min_kernel_compat);
    let kernel_ver = SemVer::parse(&req.kernel_version);
    let (Some(min_v), Some(k_v)) = (plugin_min, kernel_ver) else {
        return CompatNegotiationResult {
            compatible: false,
            status: CompatNegotiationStatus::MalformedVersion,
            negotiated_protocol_major: meta.compat.protocol_major,
            negotiated_protocol_minor: meta.compat.protocol_minor,
            kernel_version: req.kernel_version.clone(),
            granted_capabilities: Vec::new(),
            missing_capabilities: Vec::new(),
            reason: Some("malformed SemVer in handshake".to_string()),
            extra: BTreeMap::new(),
        };
    };

    if req.protocol_major != meta.compat.protocol_major {
        return CompatNegotiationResult {
            compatible: false,
            status: CompatNegotiationStatus::IncompatibleProtocolMajor,
            negotiated_protocol_major: meta.compat.protocol_major,
            negotiated_protocol_minor: meta.compat.protocol_minor,
            kernel_version: req.kernel_version.clone(),
            granted_capabilities: Vec::new(),
            missing_capabilities: Vec::new(),
            reason: Some(format!(
                "protocol major mismatch: kernel={} plugin={}",
                req.protocol_major, meta.compat.protocol_major
            )),
            extra: BTreeMap::new(),
        };
    }

    let max_ok = match &meta.compat.max_kernel_compat {
        Some(raw) => SemVer::parse(raw).is_some_and(|max_v| k_v <= max_v),
        None => true,
    };
    if k_v < min_v || !max_ok {
        return CompatNegotiationResult {
            compatible: false,
            status: CompatNegotiationStatus::IncompatibleKernelVersion,
            negotiated_protocol_major: meta.compat.protocol_major,
            negotiated_protocol_minor: meta.compat.protocol_minor.min(req.protocol_minor),
            kernel_version: req.kernel_version.clone(),
            granted_capabilities: Vec::new(),
            missing_capabilities: Vec::new(),
            reason: Some(format!(
                "kernel {} outside supported range [{}, {:?}]",
                req.kernel_version, meta.compat.min_kernel_compat, meta.compat.max_kernel_compat
            )),
            extra: BTreeMap::new(),
        };
    }

    let mut granted = Vec::new();
    let mut missing = Vec::new();
    for cap in &meta.compat.capability_set {
        if req.capability_set.is_empty() || req.capability_set.contains(cap) {
            granted.push(cap.clone());
        } else {
            missing.push(cap.clone());
        }
    }

    let status = if missing.is_empty() {
        CompatNegotiationStatus::Compatible
    } else {
        CompatNegotiationStatus::DegradedCapabilities
    };

    CompatNegotiationResult {
        compatible: true,
        status,
        negotiated_protocol_major: meta.compat.protocol_major,
        negotiated_protocol_minor: meta.compat.protocol_minor.min(req.protocol_minor),
        kernel_version: req.kernel_version.clone(),
        granted_capabilities: granted,
        missing_capabilities: missing,
        reason: None,
        extra: BTreeMap::new(),
    }
}

fn parse_handshake_params(meta: &SidecarHandlerMeta, params: Value) -> CompatHandshake {
    if let Ok(full) = serde_json::from_value::<CompatHandshake>(params.clone()) {
        return full;
    }
    let protocol_major = params
        .get("protocolMajor")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(KERNEL_PROTOCOL_MAJOR);
    let protocol_minor = params
        .get("protocolMinor")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(KERNEL_PROTOCOL_MINOR);
    let kernel_version = params
        .get("kernelVersion")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| KERNEL_VERSION.to_string());
    let capability_set = params
        .get("capabilitySet")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let min_kernel_compat = params
        .get("minKernelCompat")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| meta.compat.min_kernel_compat.clone());
    let max_kernel_compat = params
        .get("maxKernelCompat")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| meta.compat.max_kernel_compat.clone());

    CompatHandshake {
        plugin_id: opt_str(&params, "pluginId")
            .unwrap_or(&meta.plugin_id)
            .to_string(),
        plugin_version: opt_str(&params, "pluginVersion")
            .unwrap_or(&meta.version)
            .to_string(),
        kernel_version,
        protocol_major,
        protocol_minor,
        min_kernel_compat,
        max_kernel_compat,
        capability_set,
        extra: BTreeMap::new(),
    }
}

/// Dispatch one parsed JSON-RPC 2.0 request line against built-in lifecycle RPCs or `service`.
pub async fn dispatch_rpc_line<S: SidecarService>(
    line: &str,
    service: &Arc<S>,
    ctx: &SidecarCallContext,
) -> SidecarRpcResponse {
    dispatch_rpc_line_with_flag(line, service, ctx).await.0
}

async fn dispatch_rpc_line_with_flag<S: SidecarService>(
    line: &str,
    service: &Arc<S>,
    ctx: &SidecarCallContext,
) -> (SidecarRpcResponse, bool) {
    let req: SidecarRpcRequest = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(err) => {
            return (
                SidecarRpcResponse::err(
                    0,
                    JSONRPC_ERR_PARSE,
                    format!("invalid JSON-RPC request: {err}"),
                    None,
                ),
                false,
            );
        }
    };

    let meta = service.meta();
    let resp = match req.method.as_str() {
        "plugin.health" => {
            let mut extra = BTreeMap::new();
            extra.insert(
                "protocol".to_string(),
                json!(format!(
                    "{}.{}",
                    meta.compat.protocol_major, meta.compat.protocol_minor
                )),
            );
            extra.insert(
                "protocolMajor".to_string(),
                json!(meta.compat.protocol_major),
            );
            extra.insert(
                "protocolMinor".to_string(),
                json!(meta.compat.protocol_minor),
            );
            extra.insert(
                "capabilities".to_string(),
                json!(meta.compat.capability_set),
            );
            let reply = SidecarHealthReply {
                ok: true,
                plugin_id: meta.plugin_id,
                version: meta.version,
                protocol_version: PLUGIN_PROTOCOL_VERSION,
                ready: !ctx.drain.is_draining(),
                draining: ctx.drain.is_draining(),
                in_flight: ctx.drain.in_flight(),
                detail: None,
                extra,
            };
            match serde_json::to_value(reply) {
                Ok(v) => SidecarRpcResponse::ok(req.id, v),
                Err(e) => {
                    SidecarRpcResponse::err(req.id, JSONRPC_ERR_INTERNAL, e.to_string(), None)
                }
            }
        }
        "plugin.describe" => match serde_json::to_value(meta) {
            Ok(v) => SidecarRpcResponse::ok(req.id, v),
            Err(e) => SidecarRpcResponse::err(req.id, JSONRPC_ERR_INTERNAL, e.to_string(), None),
        },
        "plugin.handshake" => {
            let handshake = parse_handshake_params(&meta, req.params);
            let result = evaluate_handshake(&meta, &handshake);
            match serde_json::to_value(result) {
                Ok(v) => SidecarRpcResponse::ok(req.id, v),
                Err(e) => {
                    SidecarRpcResponse::err(req.id, JSONRPC_ERR_INTERNAL, e.to_string(), None)
                }
            }
        }
        "plugin.drain" => {
            let timeout_ms = req
                .params
                .get("drainTimeoutMs")
                .or_else(|| req.params.get("timeoutMs"))
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_PLUGIN_DRAIN_TIMEOUT_MS);
            let delay_ms = req
                .params
                .get("delayMs")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            ctx.drain.begin_drain();
            if delay_ms > 0 {
                sleep(Duration::from_millis(delay_ms)).await;
            }
            let drained = ctx.drain.wait_drained(timeout_ms).await;
            SidecarRpcResponse::ok(
                req.id,
                json!({
                    "ok": true,
                    "drained": drained,
                    "draining": ctx.drain.is_draining(),
                    "inFlight": ctx.drain.in_flight(),
                }),
            )
        }
        "plugin.shutdown" => {
            return (
                SidecarRpcResponse::ok(req.id, json!({ "ok": true, "shuttingDown": true })),
                true,
            );
        }
        other => {
            if ctx.drain.is_draining() {
                return (
                    SidecarRpcResponse::err(
                        req.id,
                        SIDECAR_RPC_ERR_DRAINING,
                        format!("plugin `{}` is draining; rejecting `{other}`", meta.plugin_id),
                        None,
                    ),
                    false,
                );
            }
            let _guard = ctx.drain.acquire();
            let slow_ms = resolve_delay_ms(&req.params, None);
            if slow_ms > 0 {
                sleep(Duration::from_millis(slow_ms)).await;
            }
            match service.handle(other, req.params, ctx).await {
                Ok(val) => SidecarRpcResponse::ok(req.id, val),
                Err(err) => SidecarRpcResponse::err(req.id, err.code, err.message, err.data),
            }
        }
    };
    (resp, false)
}

async fn serve_stream<R, W, S>(
    reader: R,
    mut writer: W,
    service: Arc<S>,
    ctx: SidecarCallContext,
) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    S: SidecarService,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<(String, bool)>();
    let drain_for_writer = Arc::clone(&ctx.drain);
    let writer_task = tokio::spawn(async move {
        while let Some((encoded, should_shutdown)) = rx.recv().await {
            if let Err(err) = writer.write_all(encoded.as_bytes()).await {
                return Err(err);
            }
            if let Err(err) = writer.write_all(b"\n").await {
                return Err(err);
            }
            if let Err(err) = writer.flush().await {
                return Err(err);
            }
            if should_shutdown {
                drain_for_writer.trigger_shutdown();
            }
        }
        Ok(())
    });

    let mut lines = BufReader::new(reader).lines();
    let mut in_flight_tasks = Vec::new();
    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_owned = trimmed.to_string();
        let svc = Arc::clone(&service);
        let call_ctx = ctx.clone();
        let out = tx.clone();
        let (notify_tx, mut notify_rx) = mpsc::unbounded_channel::<Value>();
        let out_for_notify = tx.clone();
        let notify_forwarder = tokio::spawn(async move {
            while let Some(params) = notify_rx.recv().await {
                let notif = json!({
                    "jsonrpc": "2.0",
                    "method": "stream.delta",
                    "params": params,
                });
                match serde_json::to_string(&notif) {
                    Ok(encoded) => {
                        if let Err(err) = out_for_notify.send((encoded, false)) {
                            eprintln!("[plugin-common] notification channel closed: {err}");
                            break;
                        }
                    }
                    Err(err) => {
                        eprintln!("[plugin-common] serialize notification error: {err}");
                    }
                }
            }
        });
        let handle = tokio::spawn(async move {
            let (resp, should_shutdown) = with_stream_notifier(
                notify_tx,
                dispatch_rpc_line_with_flag(&line_owned, &svc, &call_ctx),
            )
            .await;
            if let Err(err) = notify_forwarder.await {
                eprintln!("[plugin-common] notify forwarder join error: {err}");
            }
            match serde_json::to_string(&resp) {
                Ok(encoded) => {
                    if let Err(err) = out.send((encoded, should_shutdown)) {
                        eprintln!("[plugin-common] response channel closed: {err}");
                    }
                }
                Err(err) => {
                    eprintln!("[plugin-common] serialize response error: {err}");
                }
            }
        });
        in_flight_tasks.push(handle);
    }

    for task in in_flight_tasks {
        if let Err(err) = task.await {
            eprintln!("[plugin-common] rpc task join error: {err}");
        }
    }
    drop(tx);
    match writer_task.await {
        Ok(res) => res,
        Err(err) => Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("writer task join error: {err}"),
        )),
    }
}

/// Run the shared Sidecar JSON-RPC 2.0 server over UDS or stdio until EOF or shutdown.
pub async fn run_sidecar_server<S: SidecarService>(
    service: Arc<S>,
    transport: SidecarTransportConfig,
) -> std::io::Result<()> {
    let drain = Arc::new(DrainController::default());
    let ctx = SidecarCallContext {
        rehearsal_mode: std::env::var("HA_PLUGIN_REHEARSAL_MODE")
            .ok()
            .filter(|v| !v.trim().is_empty()),
        drain: Arc::clone(&drain),
    };

    match transport {
        SidecarTransportConfig::Stdio => {
            let stdin = tokio::io::stdin();
            let stdout = tokio::io::stdout();
            tokio::select! {
                res = serve_stream(stdin, stdout, service, ctx) => res,
                _ = drain.wait_shutdown() => {
                    // Tokio's stdin adapter runs on a blocking worker thread that won't unblock
                    // until fd 0 reaches EOF; response is already flushed before shutdown_notify.
                    std::process::exit(0);
                }
            }
        }
        SidecarTransportConfig::Uds(sock_path) => {
            if let Some(parent) = sock_path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            if sock_path.exists() {
                tokio::fs::remove_file(&sock_path).await?;
            }
            let listener = UnixListener::bind(&sock_path)?;
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (stream, _) = accepted?;
                        let (r, w) = stream.into_split();
                        let svc = Arc::clone(&service);
                        let call_ctx = ctx.clone();
                        tokio::spawn(async move {
                            if let Err(err) = serve_stream(r, w, svc, call_ctx).await {
                                eprintln!("[plugin-common] UDS client error: {}", err);
                            }
                        });
                    }
                    _ = drain.wait_shutdown() => {
                        break;
                    }
                }
            }
            if sock_path.exists() {
                tokio::fs::remove_file(&sock_path).await?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_service() -> Arc<FnSidecarService<impl for<'a> Fn(&'a str, Value, &'a SidecarCallContext) -> BoxFuture<'a, Result<Value, RpcServiceError>> + Send + Sync + 'static>> {
        let meta = build_meta(
            "plugin-test",
            "1.2.3",
            PluginKind::Tool,
            PluginRiskTier::Low,
            vec!["cap.alpha", "cap.beta"],
            vec!["test.echo"],
        );
        FnSidecarService::new(meta, |method, params, _ctx| {
            Box::pin(async move {
                match method {
                    "test.echo" => Ok(json!({ "echo": params })),
                    other => Err(RpcServiceError::method_not_found("plugin-test", other)),
                }
            })
        })
    }

    #[test]
    fn transport_parses_socket_uds_and_stdio() {
        assert_eq!(
            SidecarTransportConfig::from_args_iter(["--socket", "/tmp/a.sock"]),
            SidecarTransportConfig::Uds(PathBuf::from("/tmp/a.sock"))
        );
        assert_eq!(
            SidecarTransportConfig::from_args_iter(["--uds=/tmp/b.sock"]),
            SidecarTransportConfig::Uds(PathBuf::from("/tmp/b.sock"))
        );
        assert_eq!(
            SidecarTransportConfig::from_args_iter(["--stdio"]),
            SidecarTransportConfig::Stdio
        );
    }

    #[tokio::test]
    async fn lifecycle_handshake_health_and_drain() {
        let svc = test_service();
        let drain = Arc::new(DrainController::default());
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("loopback_mock".to_string()),
            drain: Arc::clone(&drain),
        };

        // Compatible handshake
        let ok_hs = dispatch_rpc_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"plugin.handshake","params":{"protocolMajor":1,"protocolMinor":0,"kernelVersion":"0.1.0","capabilitySet":["cap.alpha","cap.beta"]}}"#,
            &svc,
            &ctx,
        )
        .await;
        assert_eq!(ok_hs.result.as_ref().and_then(|v| v.get("compatible")).and_then(Value::as_bool), Some(true));

        // Incompatible major rejected Fail-Closed
        let bad_hs = dispatch_rpc_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"plugin.handshake","params":{"protocolMajor":2,"protocolMinor":0,"kernelVersion":"0.1.0"}}"#,
            &svc,
            &ctx,
        )
        .await;
        assert_eq!(bad_hs.result.as_ref().and_then(|v| v.get("compatible")).and_then(Value::as_bool), Some(false));
        assert_eq!(
            bad_hs.result.as_ref().and_then(|v| v.get("status")).and_then(Value::as_str),
            Some("incompatible_protocol_major")
        );

        // Health includes version, protocol, capabilities, inFlight, draining
        let health = dispatch_rpc_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"plugin.health","params":{}}"#,
            &svc,
            &ctx,
        )
        .await;
        let hv = health.result.expect("health result");
        assert_eq!(hv.get("version").and_then(Value::as_str), Some("1.2.3"));
        assert_eq!(hv.get("protocol").and_then(Value::as_str), Some("1.0"));
        assert_eq!(hv.get("draining").and_then(Value::as_bool), Some(false));
        assert_eq!(hv.get("inFlight").and_then(Value::as_u64), Some(0));
        assert_eq!(
            hv.get("capabilities").and_then(Value::as_array).map(Vec::len),
            Some(2)
        );

        // Drain accepts timeoutMs alias and rejects subsequent business RPCs
        let dr = dispatch_rpc_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"plugin.drain","params":{"timeoutMs":500}}"#,
            &svc,
            &ctx,
        )
        .await;
        assert_eq!(dr.result.as_ref().and_then(|v| v.get("drained")).and_then(Value::as_bool), Some(true));

        let rejected = dispatch_rpc_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"test.echo","params":{"x":1}}"#,
            &svc,
            &ctx,
        )
        .await;
        assert_eq!(rejected.error.as_ref().map(|e| e.code), Some(SIDECAR_RPC_ERR_DRAINING));
    }

    #[tokio::test]
    async fn concurrent_slow_rpc_observed_by_health_and_drain() {
        let svc = test_service();
        let drain = Arc::new(DrainController::default());
        let ctx = SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::clone(&drain),
        };

        let svc_c = Arc::clone(&svc);
        let ctx_c = ctx.clone();
        let slow_task = tokio::spawn(async move {
            dispatch_rpc_line(
                r#"{"jsonrpc":"2.0","id":10,"method":"test.echo","params":{"delayMs":120,"v":"ok"}}"#,
                &svc_c,
                &ctx_c,
            )
            .await
        });

        sleep(Duration::from_millis(25)).await;
        let health = dispatch_rpc_line(
            r#"{"jsonrpc":"2.0","id":11,"method":"plugin.health","params":{}}"#,
            &svc,
            &ctx,
        )
        .await;
        assert_eq!(
            health.result.as_ref().and_then(|v| v.get("inFlight")).and_then(Value::as_u64),
            Some(1)
        );

        let drain_resp = dispatch_rpc_line(
            r#"{"jsonrpc":"2.0","id":12,"method":"plugin.drain","params":{"drainTimeoutMs":2000}}"#,
            &svc,
            &ctx,
        )
        .await;
        assert_eq!(
            drain_resp.result.as_ref().and_then(|v| v.get("drained")).and_then(Value::as_bool),
            Some(true)
        );
        let slow_resp = slow_task.await.expect("slow task");
        assert!(slow_resp.result.is_some());
    }
}