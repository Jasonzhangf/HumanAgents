//! Real stdio JSON-RPC 2.0 MCP client for spawning external MCP servers
//! (`initialize` -> `notifications/initialized` -> `tools/list` / `tools/call`).

use plugin_common::RpcServiceError;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::time::{timeout, Duration};

async fn send_rpc(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, RpcServiceError> {
    let req = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let line = format!("{req}\n");
    stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|e| RpcServiceError::internal(format!("MCP stdin write failed: {e}")))?;
    stdin
        .flush()
        .await
        .map_err(|e| RpcServiceError::internal(format!("MCP stdin flush failed: {e}")))?;

    loop {
        let mut resp_line = String::new();
        let n = stdout
            .read_line(&mut resp_line)
            .await
            .map_err(|e| RpcServiceError::internal(format!("MCP stdout read failed: {e}")))?;
        if n == 0 {
            return Err(RpcServiceError::internal(format!(
                "MCP server closed stdout unexpectedly while awaiting `{method}` (id={id})"
            )));
        }
        let trimmed = resp_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: Value = serde_json::from_str(trimmed)
            .map_err(|e| RpcServiceError::internal(format!("MCP invalid JSON response: {e}")))?;
        // Skip unsolicited server notifications lacking matching `id`.
        if val.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(err) = val.get("error") {
            return Err(RpcServiceError::internal(format!("MCP error for {method}: {err}")));
        }
        return Ok(val.get("result").cloned().unwrap_or(Value::Null));
    }
}

async fn send_notification(
    stdin: &mut ChildStdin,
    method: &str,
    params: Value,
) -> Result<(), RpcServiceError> {
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    stdin
        .write_all(format!("{msg}\n").as_bytes())
        .await
        .map_err(|e| RpcServiceError::internal(format!("MCP notification write failed: {e}")))?;
    stdin
        .flush()
        .await
        .map_err(|e| RpcServiceError::internal(format!("MCP notification flush failed: {e}")))
}

pub async fn run_stdio_mcp_request(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    method: &str,
    params: Value,
    timeout_ms: u64,
) -> Result<(Value, Value), RpcServiceError> {
    let mut cmd = Command::new(command);
    cmd.args(args)
        .envs(env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|e| RpcServiceError::internal(format!("spawn MCP `{command}` failed: {e}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| RpcServiceError::internal("missing MCP child stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| RpcServiceError::internal("missing MCP child stdout"))?;
    let mut reader = BufReader::new(stdout);

    let fut = async {
        let init_result = send_rpc(
            &mut stdin,
            &mut reader,
            1,
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "mini-daemon-plugin-mcp", "version": "0.2.0" },
            }),
        )
        .await?;
        send_notification(&mut stdin, "notifications/initialized", json!({})).await?;
        let op_result = send_rpc(&mut stdin, &mut reader, 2, method, params).await?;
        Ok::<(Value, Value), RpcServiceError>((init_result, op_result))
    };

    let result = timeout(Duration::from_millis(timeout_ms.max(500)), fut)
        .await
        .map_err(|_| RpcServiceError::internal(format!("MCP `{command}` timed out after {timeout_ms}ms")))?;
    drop(stdin);
    if let Err(err) = child.kill().await {
        if err.kind() != std::io::ErrorKind::InvalidInput {
            eprintln!("[plugin-mcp] child kill warning: {err}");
        }
    }
    result
}
