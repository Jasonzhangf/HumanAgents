//! Shared Unix Domain Socket (NDJSON JSON-RPC 2.0) server loop for standalone
//! HumanAgent Sidecar plugins (`ha-plugin-agy`, `ha-plugin-pi`, `ha-plugin-qqbot`).
//!
//! Enforces the canonical `ha_types::plugin::*` wire contract:
//! - CLI `--socket <path>` (or `--socket=<path>`) and env `HA_PLUGIN_{SOCKET,ID,VERSION,DATA_DIR,REHEARSAL_MODE,PROTOCOL}`
//! - Built-in lifecycle handlers: `plugin.health` (`SidecarHealthReply`) and `plugin.shutdown`
//! - Mode `0600` UDS socket with RAII cleanup on shutdown/drop

use ha_types::{
    SidecarHealthReply, SidecarRpcError, SidecarRpcRequest, SidecarRpcResponse,
    PLUGIN_PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

pub const JSONRPC_ERR_INVALID_REQUEST: i64 = -32600;
pub const JSONRPC_ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const JSONRPC_ERR_INVALID_PARAMS: i64 = -32602;
pub const JSONRPC_ERR_INTERNAL: i64 = -32000;

/// Parsed runtime configuration shared by all standalone Sidecar binaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarConfig {
    pub plugin_id: String,
    pub version: String,
    pub socket_path: PathBuf,
    pub data_dir: PathBuf,
    pub rehearsal_mode: String,
    pub protocol_version: u32,
}

impl SidecarConfig {
    /// Parses CLI `--socket` and `HA_PLUGIN_*` environment variables with fail-fast validation.
    pub fn from_env_and_args(
        default_plugin_id: &str,
        default_version: &str,
    ) -> Result<Self, String> {
        let args: Vec<String> = std::env::args().collect();
        let socket_arg = parse_socket_arg(&args)?;
        let socket_raw = socket_arg
            .or_else(|| env_non_empty("HA_PLUGIN_SOCKET"))
            .ok_or_else(|| {
                "missing sidecar socket path: pass --socket <path> or set HA_PLUGIN_SOCKET"
                    .to_string()
            })?;
        let plugin_id =
            env_non_empty("HA_PLUGIN_ID").unwrap_or_else(|| default_plugin_id.to_string());
        let version =
            env_non_empty("HA_PLUGIN_VERSION").unwrap_or_else(|| default_version.to_string());
        let data_dir = env_non_empty("HA_PLUGIN_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_data_dir(&plugin_id));
        let rehearsal_mode = env_non_empty("HA_PLUGIN_REHEARSAL_MODE")
            .unwrap_or_else(|| "production".to_string());
        let protocol_version = match env_non_empty("HA_PLUGIN_PROTOCOL") {
            Some(raw) => raw.parse::<u32>().map_err(|e| {
                format!("invalid HA_PLUGIN_PROTOCOL '{raw}': {e}")
            })?,
            None => PLUGIN_PROTOCOL_VERSION,
        };
        if protocol_version != PLUGIN_PROTOCOL_VERSION {
            return Err(format!(
                "unsupported HA_PLUGIN_PROTOCOL {protocol_version} (expected {PLUGIN_PROTOCOL_VERSION})"
            ));
        }

        Ok(Self {
            plugin_id,
            version,
            socket_path: PathBuf::from(socket_raw),
            data_dir,
            rehearsal_mode,
            protocol_version,
        })
    }

    /// Returns `true` when running inside an isolated rehearsal mode (`loopback_mock` or `dry_run_sink`).
    pub fn is_rehearsal_mode(&self) -> bool {
        matches!(
            self.rehearsal_mode.as_str(),
            "loopback_mock" | "dry_run_sink"
        )
    }
}

pub type SidecarRpcFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Value, SidecarRpcError>> + Send + 'a>>;

/// Domain-specific RPC dispatcher plugged into [`run_sidecar_uds_server`].
pub trait SidecarHandler: Send + Sync {
    fn handle<'a>(
        &'a self,
        cfg: &'a SidecarConfig,
        method: &'a str,
        params: Value,
    ) -> SidecarRpcFuture<'a>;
}

pub fn rpc_error(code: i64, message: impl Into<String>) -> SidecarRpcError {
    SidecarRpcError {
        code,
        message: message.into(),
        data: None,
    }
}

pub fn rpc_invalid_params(message: impl Into<String>) -> SidecarRpcError {
    rpc_error(JSONRPC_ERR_INVALID_PARAMS, message)
}

pub fn rpc_method_not_found(method: &str) -> SidecarRpcError {
    rpc_error(
        JSONRPC_ERR_METHOD_NOT_FOUND,
        format!("method not found: {method}"),
    )
}

pub fn rpc_internal_error(message: impl Into<String>) -> SidecarRpcError {
    rpc_error(JSONRPC_ERR_INTERNAL, message)
}

pub fn optional_str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn require_str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str, SidecarRpcError> {
    optional_str_param(params, key)
        .ok_or_else(|| rpc_invalid_params(format!("missing required string parameter '{key}'")))
}

/// RAII guard removing the bound UDS socket file on graceful shutdown or error exit.
struct SocketFileGuard(PathBuf);

impl Drop for SocketFileGuard {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = std::fs::remove_file(&self.0) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!(
                        "[ha-sidecar] failed to remove UDS socket {}: {err}",
                        self.0.display()
                    );
                }
            }
        }
    }
}

/// Runs the shared UDS NDJSON JSON-RPC 2.0 server loop until `plugin.shutdown` is received.
pub async fn run_sidecar_uds_server<H: SidecarHandler>(
    cfg: SidecarConfig,
    handler: H,
) -> Result<(), String> {
    prepare_socket_path(&cfg.socket_path)?;
    let listener = UnixListener::bind(&cfg.socket_path).map_err(|e| {
        format!(
            "failed to bind sidecar UDS socket {}: {e}",
            cfg.socket_path.display()
        )
    })?;
    let _socket_guard = SocketFileGuard(cfg.socket_path.clone());
    set_socket_mode_0600(&cfg.socket_path)?;

    loop {
        let (stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("sidecar UDS accept failed: {e}"))?;
        let should_shutdown = handle_connection(stream, &cfg, &handler).await?;
        if should_shutdown {
            break;
        }
    }
    Ok(())
}

async fn handle_connection<H: SidecarHandler>(
    stream: UnixStream,
    cfg: &SidecarConfig,
    handler: &H,
) -> Result<bool, String> {
    let (read_half, mut write_half) = stream.into_split();
    let mut lines = BufReader::new(read_half).lines();

    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|e| format!("sidecar UDS read failed: {e}"))?
    {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req = match serde_json::from_str::<SidecarRpcRequest>(trimmed) {
            Ok(req) if req.jsonrpc == "2.0" => req,
            Ok(req) => {
                let resp = error_response(
                    req.id,
                    rpc_error(JSONRPC_ERR_INVALID_REQUEST, "jsonrpc must equal '2.0'"),
                );
                write_response(&mut write_half, &resp).await?;
                continue;
            }
            Err(err) => {
                let resp = error_response(
                    0,
                    rpc_error(
                        JSONRPC_ERR_INVALID_REQUEST,
                        format!("invalid JSON-RPC request: {err}"),
                    ),
                );
                write_response(&mut write_half, &resp).await?;
                continue;
            }
        };

        if req.method == "plugin.health" {
            let reply = SidecarHealthReply {
                ok: true,
                plugin_id: cfg.plugin_id.clone(),
                version: cfg.version.clone(),
                protocol_version: cfg.protocol_version,
                ready: true,
                detail: Some(format!("mode={}", cfg.rehearsal_mode)),
            };
            let val = serde_json::to_value(reply)
                .map_err(|e| format!("failed to serialize SidecarHealthReply: {e}"))?;
            write_response(&mut write_half, &ok_response(req.id, val)).await?;
            continue;
        }

        if req.method == "plugin.shutdown" {
            let reason = optional_str_param(&req.params, "reason").unwrap_or("requested");
            let resp = ok_response(
                req.id,
                json!({
                    "ok": true,
                    "pluginId": cfg.plugin_id,
                    "version": cfg.version,
                    "reason": reason,
                }),
            );
            write_response(&mut write_half, &resp).await?;
            return Ok(true);
        }

        let resp = match handler.handle(cfg, &req.method, req.params).await {
            Ok(val) => ok_response(req.id, val),
            Err(err) => error_response(req.id, err),
        };
        write_response(&mut write_half, &resp).await?;
    }

    Ok(false)
}

fn ok_response(id: u64, result: Value) -> SidecarRpcResponse {
    SidecarRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: Some(result),
        error: None,
    }
}

fn error_response(id: u64, error: SidecarRpcError) -> SidecarRpcResponse {
    SidecarRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(error),
    }
}

async fn write_response(
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    resp: &SidecarRpcResponse,
) -> Result<(), String> {
    let mut encoded = serde_json::to_string(resp)
        .map_err(|e| format!("failed to encode SidecarRpcResponse: {e}"))?;
    encoded.push('\n');
    writer
        .write_all(encoded.as_bytes())
        .await
        .map_err(|e| format!("sidecar UDS write failed: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("sidecar UDS flush failed: {e}"))
}

fn parse_socket_arg(args: &[String]) -> Result<Option<String>, String> {
    let mut idx = 1usize;
    while idx < args.len() {
        let arg = &args[idx];
        if arg == "--socket" {
            let val = args
                .get(idx + 1)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "--socket requires a non-empty path argument".to_string())?;
            return Ok(Some(val.to_string()));
        }
        if let Some(val) = arg.strip_prefix("--socket=") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Err("--socket= requires a non-empty path argument".to_string());
            }
            return Ok(Some(trimmed.to_string()));
        }
        idx += 1;
    }
    Ok(None)
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn default_data_dir(plugin_id: &str) -> PathBuf {
    ha_types::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".humanagent")
        .join("plugins")
        .join(plugin_id)
}

fn prepare_socket_path(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!("failed to create socket parent {}: {e}", parent.display())
            })?;
        }
    }
    if path.exists() {
        std::fs::remove_file(path)
            .map_err(|e| format!("failed to remove stale socket {}: {e}", path.display()))?;
    }
    Ok(())
}

fn set_socket_mode_0600(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
            format!("failed to chmod 0600 socket {}: {e}", path.display())
        })?;
    }
    Ok(())
}
