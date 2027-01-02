//! Shared pure/IO utilities reused across all `mini-daemon` Sidecar plugins.
//!
//! Centralizes CLI resolution, command execution with timeout, bounded event rings,
//! atomic JSON persistence, host safety red-lines, and lightweight local HTTP POST.

use crate::{RpcServiceError, SidecarCallContext};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::time::{timeout, Duration};

/// Host safety red-line command patterns blocked unconditionally by all execution plugins.
pub const HOST_BLOCKED_CMD_PATTERNS: &[&str] = &[
    "rm -rf /",
    "rm -rf ~",
    "mkfs",
    "diskutil erase",
    "dd of=/dev/",
    "chmod -r 777 /",
    "tmux kill-server",
];

/// Current Unix epoch timestamp in milliseconds.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Read an optional UTF-8 string parameter with trimmed non-empty semantics.
pub fn opt_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Read an optional `u64` parameter.
pub fn opt_u64(params: &Value, key: &str) -> Option<u64> {
    params.get(key).and_then(Value::as_u64)
}

/// Read an optional `bool` parameter.
pub fn opt_bool(params: &Value, key: &str) -> Option<bool> {
    params.get(key).and_then(Value::as_bool)
}

/// Return true if a shell command matches a host safety red-line pattern.
pub fn is_dangerous_command(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    HOST_BLOCKED_CMD_PATTERNS.iter().any(|p| lower.contains(p))
}

/// Locate a CLI binary from an explicit environment override or `PATH`.
pub fn locate_cli_binary(env_override: &str, bin_name: &str) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(env_override) {
        let p = PathBuf::from(explicit.trim());
        if p.exists() {
            return Some(p);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Shared `zterm` CLI locator (`HA_ZTERM_BIN` -> `PATH` -> `~/.local/bin/zterm`).
pub fn locate_zterm_binary() -> Option<PathBuf> {
    if let Some(p) = locate_cli_binary("HA_ZTERM_BIN", "zterm") {
        return Some(p);
    }
    if let Ok(home) = std::env::var("HOME") {
        let local_bin = PathBuf::from(home).join(".local").join("bin").join("zterm");
        if local_bin.is_file() {
            return Some(local_bin);
        }
    }
    None
}

const TRUTHY_FLAGS: &[&str] = &["1", "true", "TRUE", "yes"];

const HERMETIC_MODES: &[&str] = &["echo", "hermetic", "mock", "rehearsal"];

const HERMETIC_PROVIDERS: &[&str] = &["echo", "fake"];

/// Returns true when environment variable `var` is set to a truthy flag (`1`, `true`, `TRUE`, `yes`).
pub fn is_truthy_env(var: &str) -> bool {
    std::env::var(var).ok().is_some_and(|v| {
        let trimmed = v.trim();
        crate::find_rule(TRUTHY_FLAGS, |flag| *flag == trimmed)
            .ok()
            .flatten()
            .is_some()
    })
}

/// Returns true when the call should run in deterministic hermetic/echo mode.
pub fn is_hermetic_mode(params: &Value, ctx: &SidecarCallContext) -> bool {
    ctx.rehearsal_mode.is_some()
        || opt_str(params, "mode").is_some_and(|m| {
            let lower = m.to_ascii_lowercase();
            crate::find_rule(HERMETIC_MODES, |name| *name == lower)
                .ok()
                .flatten()
                .is_some()
        })
        || opt_str(params, "provider").is_some_and(|p| {
            let lower = p.to_ascii_lowercase();
            crate::find_rule(HERMETIC_PROVIDERS, |name| *name == lower)
                .ok()
                .flatten()
                .is_some()
        })
        || ["HA_ECHO_MODE", "HA_HERMETIC"].iter().any(|var| is_truthy_env(var))
}

/// Resolve the active daemon data root (`params.dataRoot` -> `HA_DATA_ROOT` -> `MINI_DAEMON_DATA_DIR` -> `~/.humanagent`).
pub fn resolve_data_root(params: &Value) -> PathBuf {
    if let Some(p) = opt_str(params, "dataRoot") {
        return PathBuf::from(p);
    }
    for key in ["HA_DATA_ROOT", "MINI_DAEMON_DATA_DIR"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".humanagent")
}

/// Run a CLI subprocess with timeout and capture `(success, exit_code, stdout, stderr)`.
pub async fn run_cli_capture(
    bin: &Path,
    args: &[&str],
    timeout_ms: u64,
) -> Result<(bool, i32, String, String), RpcServiceError> {
    let mut cmd = Command::new(bin);
    cmd.args(args).kill_on_drop(true);
    let fut = cmd.output();
    let output = timeout(Duration::from_millis(timeout_ms.max(200)), fut)
        .await
        .map_err(|_| RpcServiceError::internal(format!("CLI `{}` timed out after {timeout_ms}ms", bin.display())))?
        .map_err(|e| RpcServiceError::internal(format!("failed to invoke `{}`: {e}", bin.display())))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Ok((output.status.success(), output.status.code().unwrap_or(-1), stdout, stderr))
}

/// Read a JSON file if present, returning `T::default()` when missing.
pub fn read_json_file_or_default<T: DeserializeOwned + Default>(
    path: &Path,
) -> Result<T, RpcServiceError> {
    if !path.exists() {
        return Ok(T::default());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| RpcServiceError::internal(format!("read {} failed: {e}", path.display())))?;
    serde_json::from_str::<T>(&raw)
        .map_err(|e| RpcServiceError::internal(format!("parse {} failed: {e}", path.display())))
}

/// Read a JSON array file, accepting either a top-level array or `{ "<field>": [...] }`.
pub fn read_json_array_or_field(path: &Path, field: &str) -> Result<Vec<Value>, RpcServiceError> {
    let raw: Value = read_json_file_or_default(path)?;
    if let Some(arr) = raw.as_array() {
        return Ok(arr.clone());
    }
    if let Some(arr) = raw.get(field).and_then(Value::as_array) {
        return Ok(arr.clone());
    }
    Ok(Vec::new())
}

/// Declarative specification for a CLI-bridge execution backend Sidecar (`plugin-agy`, `plugin-pi`).
pub struct CliBackendSpec {
    pub backend_id: &'static str,
    pub plugin_id: &'static str,
    pub env_bin_override: &'static str,
    pub binary_name: &'static str,
    pub prompt_flag: &'static str,
    pub supports_capabilities: bool,
    pub supports_clear_session: bool,
    pub supports_native_flag: bool,
    pub models: &'static [&'static str],
}

#[derive(Clone, Copy)]
enum CliBackendMethod {
    Status,
    Capabilities,
    ClearSession,
    StreamStep,
    Complete,
}

// @table:protocols object=CliBackendMethod module=plugin_common dir=in
const CLI_BACKEND_METHOD_TABLE: &[(&str, CliBackendMethod)] = &[
    ("backend.status", CliBackendMethod::Status),
    ("backend.capabilities", CliBackendMethod::Capabilities),
    ("backend.clear_session", CliBackendMethod::ClearSession),
    ("backend.stream_step", CliBackendMethod::StreamStep),
    ("backend.complete", CliBackendMethod::Complete),
];

/// Shared RPC dispatcher for CLI-bridge execution backend Sidecars.
pub async fn handle_cli_backend_method(
    spec: &CliBackendSpec,
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let prompt_mode = opt_str(&params, "promptMode").unwrap_or("humanagent");
    let action = crate::find_rule(CLI_BACKEND_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("backend method table error: {e}")))?
        .map(|(_, k)| *k);
    match action {
        Some(CliBackendMethod::Status) => {
            let bin = locate_cli_binary(spec.env_bin_override, spec.binary_name);
            Ok(json!({
                "ok": true,
                "backend": spec.backend_id,
                "pluginVersion": version,
                "protocol": "cli-bridge-v1",
                "promptMode": prompt_mode,
                "binaryPath": bin.as_ref().map(|p| p.display().to_string()),
                "binaryAvailable": bin.is_some(),
                "hermeticMode": is_hermetic_mode(&params, ctx),
                "rehearsalMode": ctx.rehearsal_mode,
            }))
        }
        Some(CliBackendMethod::Capabilities) if spec.supports_capabilities => Ok(json!({
            "backend": spec.backend_id,
            "pluginVersion": version,
            "streaming": true,
            "multiTurnSession": true,
            "promptModes": ["humanagent", "native"],
            "toolBridge": true,
            "hermeticMode": true,
            "models": spec.models,
        })),
        Some(CliBackendMethod::ClearSession) if spec.supports_clear_session => Ok(json!({
            "ok": true,
            "backend": spec.backend_id,
            "sessionId": opt_str(&params, "sessionId").unwrap_or("default"),
            "cleared": true,
        })),
        Some(CliBackendMethod::StreamStep) => {
            let prompt = opt_str(&params, "prompt").unwrap_or("");
            let step = opt_u64(&params, "step").unwrap_or(0) as usize;
            let tokens: Vec<&str> = prompt.split_whitespace().collect();
            let (delta, done) = if step < tokens.len() {
                (tokens[step].to_string(), step + 1 >= tokens.len())
            } else {
                (String::new(), true)
            };
            Ok(json!({
                "ok": true,
                "backend": spec.backend_id,
                "pluginVersion": version,
                "promptMode": prompt_mode,
                "step": step,
                "delta": delta,
                "done": done,
                "nextStep": if done { Value::Null } else { json!(step + 1) },
                "mode": if is_hermetic_mode(&params, ctx) { "hermetic" } else { "cli_bridge" },
            }))
        }
        Some(CliBackendMethod::Complete) => {
            let prompt = opt_str(&params, "prompt").unwrap_or("");
            let default_session = format!("{}-session-default", spec.backend_id);
            let session_id = opt_str(&params, "sessionId").unwrap_or(&default_session);
            if is_hermetic_mode(&params, ctx) {
                let text = format!("[{}:{version}:{prompt_mode}] {prompt}", spec.backend_id);
                return Ok(json!({
                    "ok": true,
                    "backend": spec.backend_id,
                    "pluginVersion": version,
                    "mode": "hermetic",
                    "promptMode": prompt_mode,
                    "sessionId": session_id,
                    "text": text,
                    "events": [{ "type": "assistant.delta", "delta": text }],
                }));
            }
            let Some(bin) = locate_cli_binary(spec.env_bin_override, spec.binary_name) else {
                return Err(RpcServiceError::internal(format!(
                    "{} CLI binary not found (set {} or run in hermetic/echo mode)",
                    spec.backend_id, spec.env_bin_override
                )));
            };
            let timeout_ms = opt_u64(&params, "timeoutMs").unwrap_or(60_000);
            let mut args = vec![spec.prompt_flag, prompt, "--session", session_id];
            if spec.supports_native_flag && prompt_mode == "native" {
                args.push("--native-prompt");
            }
            let (ok, code, stdout, stderr) = run_cli_capture(&bin, &args, timeout_ms).await?;
            if !ok {
                return Err(RpcServiceError::internal(format!(
                    "{} CLI exited {code}: {stderr}",
                    spec.backend_id
                )));
            }
            let (events, parsed_text) = parse_cli_output_events(&stdout);
            Ok(json!({
                "ok": true,
                "backend": spec.backend_id,
                "pluginVersion": version,
                "mode": "cli_bridge",
                "promptMode": prompt_mode,
                "sessionId": session_id,
                "text": if parsed_text.is_empty() { stdout } else { parsed_text },
                "events": events,
            }))
        }
        _ => Err(RpcServiceError::method_not_found(spec.plugin_id, method)),
    }
}

/// Atomically persist a JSON file (`write temp -> sync_all -> rename`).
pub fn atomic_write_json_file<T: Serialize>(
    path: &Path,
    value: &T,
) -> Result<(), RpcServiceError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            RpcServiceError::internal(format!("mkdir {} failed: {e}", parent.display()))
        })?;
    }
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| RpcServiceError::internal(format!("serialize JSON failed: {e}")))?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut file = std::fs::File::create(&tmp)
        .map_err(|e| RpcServiceError::internal(format!("create {} failed: {e}", tmp.display())))?;
    file.write_all(&bytes)
        .map_err(|e| RpcServiceError::internal(format!("write {} failed: {e}", tmp.display())))?;
    file.sync_all()
        .map_err(|e| RpcServiceError::internal(format!("fsync {} failed: {e}", tmp.display())))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        RpcServiceError::internal(format!(
            "rename {} -> {} failed: {e}",
            tmp.display(),
            path.display()
        ))
    })
}

/// Bounded in-memory event ring buffer with monotonic `seq` tracking.
pub struct BoundedRing {
    cap: usize,
    next_seq: u64,
    items: VecDeque<Value>,
}

impl BoundedRing {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            next_seq: 0,
            items: VecDeque::new(),
        }
    }

    pub fn push_event(&mut self, kind: &str, payload: Value) -> Value {
        self.next_seq += 1;
        let ev = json!({
            "seq": self.next_seq,
            "kind": kind,
            "tsMs": now_ms(),
            "payload": payload,
        });
        if self.items.len() >= self.cap {
            self.items.pop_front();
        }
        self.items.push_back(ev.clone());
        ev
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn latest_seq(&self) -> u64 {
        self.next_seq
    }

    pub fn since_seq(&self, since_seq: u64) -> Vec<Value> {
        self.items
            .iter()
            .filter(|ev| ev.get("seq").and_then(Value::as_u64).unwrap_or(0) > since_seq)
            .cloned()
            .collect()
    }
}

/// Minimal dependency-free HTTP/1.1 POST JSON client for `http://` webhook/gateway/MCP endpoints.
pub async fn http_post_json_plain(
    url: &str,
    bearer_token: Option<&str>,
    body: &Value,
    timeout_ms: u64,
) -> Result<(u16, String), RpcServiceError> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| RpcServiceError::invalid_params("only http:// supported by plain webhook client"))?;
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let body_bytes = serde_json::to_vec(body)
        .map_err(|e| RpcServiceError::internal(format!("encode HTTP body failed: {e}")))?;
    let auth_header = match bearer_token {
        Some(tok) if !tok.trim().is_empty() => format!("Authorization: Bearer {}\r\n", tok.trim()),
        _ => String::new(),
    };
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{auth_header}\r\n",
        body_bytes.len()
    );
    let fut = async {
        let mut stream = TcpStream::connect(host_port)
            .await
            .map_err(|e| RpcServiceError::internal(format!("connect {host_port} failed: {e}")))?;
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| RpcServiceError::internal(format!("write HTTP header failed: {e}")))?;
        stream
            .write_all(&body_bytes)
            .await
            .map_err(|e| RpcServiceError::internal(format!("write HTTP body failed: {e}")))?;
        stream
            .flush()
            .await
            .map_err(|e| RpcServiceError::internal(format!("flush HTTP request failed: {e}")))?;
        let mut resp = Vec::new();
        stream
            .read_to_end(&mut resp)
            .await
            .map_err(|e| RpcServiceError::internal(format!("read HTTP response failed: {e}")))?;
        let text = String::from_utf8_lossy(&resp).to_string();
        let (head, resp_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        Ok((status, resp_body.to_string()))
    };
    timeout(Duration::from_millis(timeout_ms.max(200)), fut)
        .await
        .map_err(|_| RpcServiceError::internal(format!("HTTP POST {url} timed out")))?
}

/// Parse stdout lines into structured JSONL events (falling back to plain text lines).
pub fn parse_cli_output_events(raw: &str) -> (Vec<Value>, String) {
    let mut events = Vec::new();
    let mut text_parts = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if let Some(piece) = val
                .get("delta")
                .or_else(|| val.get("text"))
                .or_else(|| val.get("content"))
                .and_then(Value::as_str)
            {
                text_parts.push(piece.to_string());
            }
            events.push(val);
        } else {
            text_parts.push(trimmed.to_string());
            events.push(json!({ "type": "assistant.delta", "delta": trimmed }));
        }
    }
    (events, text_parts.join("\n"))
}
