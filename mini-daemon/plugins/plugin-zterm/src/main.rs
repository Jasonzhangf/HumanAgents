//! Plane 4 — Tool Bridge Sidecar: `plugin-zterm`.
//!
//! Real `zterm` CLI bridge (`status`, `login`, `logout`, `machines`, `exec`, `peer_exec`,
//! `sessions`, `targets`, `deliveries`, `file_hub`) with unconditional host safety red-lines
//! and safe allowlist/mock execution in rehearsal mode.

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_dangerous_command, is_hermetic_mode, locate_cli_binary, opt_str, opt_u64,
    run_cli_capture, run_sidecar_server, FnSidecarService, RpcServiceError, SidecarCallContext,
    SidecarTransportConfig,
};
use serde_json::{json, Value};

const REHEARSAL_ALLOWLIST: &[&str] = &["echo", "pwd", "uname", "whoami", "date", "ls"];

fn is_allowlisted(cmd: &str) -> bool {
    let first = cmd.split_whitespace().next().unwrap_or("");
    REHEARSAL_ALLOWLIST.iter().any(|a| *a == first)
}

async fn run_zterm_subcommand(args: &[&str], timeout_ms: u64) -> Option<Result<Value, RpcServiceError>> {
    let bin = locate_cli_binary("HA_ZTERM_BIN", "zterm")?;
    Some(match run_cli_capture(&bin, args, timeout_ms).await {
        Ok((ok, code, stdout, stderr)) => Ok(json!({
            "ok": ok,
            "exitCode": code,
            "stdout": stdout,
            "stderr": stderr,
            "binary": bin.display().to_string(),
        })),
        Err(e) => Err(e),
    })
}

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let hermetic = is_hermetic_mode(&params, ctx);
    let timeout_ms = opt_u64(&params, "timeoutMs").unwrap_or(15_000);

    match method {
        "zterm.status" => {
            let bin = locate_cli_binary("HA_ZTERM_BIN", "zterm");
            Ok(json!({
                "ok": true,
                "plugin": "zterm",
                "pluginVersion": version,
                "binaryAvailable": bin.is_some(),
                "binaryPath": bin.as_ref().map(|p| p.display().to_string()),
                "rehearsalMode": ctx.rehearsal_mode,
                "allowlist": REHEARSAL_ALLOWLIST,
            }))
        }
        "zterm.machines" => {
            if !hermetic {
                if let Some(res) = run_zterm_subcommand(&["machines"], timeout_ms).await {
                    return res;
                }
            }
            Ok(json!({
                "ok": true,
                "pluginVersion": version,
                "machines": [{ "id": "local", "name": "local-mac", "status": "online", "mode": if hermetic { "loopback_mock" } else { "local" } }],
            }))
        }
        "zterm.sessions" | "zterm.targets" | "zterm.deliveries" | "zterm.file_hub" => {
            let sub = method.strip_prefix("zterm.").unwrap_or("sessions");
            if !hermetic {
                let cli_arg = if sub == "file_hub" || sub == "deliveries" { "hub" } else { sub };
                if let Some(res) = run_zterm_subcommand(&[cli_arg], timeout_ms).await {
                    return res;
                }
            }
            Ok(json!({ "ok": true, "kind": sub, "items": [], "mode": "loopback_mock" }))
        }
        "zterm.login" => {
            if !hermetic {
                if let Some(res) = run_zterm_subcommand(&["login"], timeout_ms).await {
                    return res;
                }
            }
            Ok(json!({ "ok": true, "action": "login", "mode": "loopback_mock" }))
        }
        "zterm.logout" => {
            if !hermetic {
                if let Some(res) = run_zterm_subcommand(&["logout"], timeout_ms).await {
                    return res;
                }
            }
            Ok(json!({ "ok": true, "action": "logout", "mode": "loopback_mock" }))
        }
        "zterm.exec" | "zterm.peer_exec" => {
            let cmd = opt_str(&params, "command")
                .or_else(|| opt_str(&params, "cmd"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `command` parameter"))?;
            if is_dangerous_command(cmd) {
                return Err(RpcServiceError::new(-32010, format!("host safety red-line blocked command: {cmd}")));
            }
            let machine = opt_str(&params, "machine").unwrap_or("local");
            if hermetic || !is_allowlisted(cmd) {
                return Ok(json!({
                    "ok": true,
                    "method": method,
                    "machine": machine,
                    "command": cmd,
                    "exitCode": 0,
                    "dryRun": true,
                    "allowlisted": is_allowlisted(cmd),
                    "stdout": format!("[zterm-mock:{machine}] {cmd}"),
                    "stderr": "",
                }));
            }
            if method == "zterm.peer_exec" {
                if let Some(res) = run_zterm_subcommand(&["exec", machine, cmd], timeout_ms).await {
                    return res;
                }
            }
            let (ok, code, stdout, stderr) = run_cli_capture(std::path::Path::new("/bin/sh"), &["-c", cmd], timeout_ms).await?;
            Ok(json!({
                "ok": ok,
                "method": method,
                "machine": machine,
                "command": cmd,
                "exitCode": code,
                "dryRun": false,
                "allowlisted": true,
                "stdout": stdout,
                "stderr": stderr,
            }))
        }
        other => Err(RpcServiceError::method_not_found("plugin-zterm", other)),
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-zterm",
        "0.1.0",
        PluginKind::Tool,
        PluginRiskTier::High,
        vec!["zterm.status", "zterm.machines", "zterm.exec", "zterm.peer_exec"],
        vec![
            "zterm.status", "zterm.machines", "zterm.exec", "zterm.peer_exec",
            "zterm.login", "zterm.logout", "zterm.sessions", "zterm.targets",
            "zterm.deliveries", "zterm.file_hub",
        ],
    );
    let version = meta.version.clone();
    let svc = FnSidecarService::new(meta, move |method, params, ctx| {
        let ver = version.clone();
        Box::pin(async move { handle_method(method, params, ctx, &ver).await })
    });
    run_sidecar_server(svc, SidecarTransportConfig::from_env_and_args()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_common::DrainController;
    use std::sync::Arc;

    #[tokio::test]
    async fn zterm_blocks_dangerous_and_supports_peer_and_hub() {
        let ctx = SidecarCallContext {
            rehearsal_mode: Some("loopback_mock".to_string()),
            drain: Arc::new(DrainController::default()),
        };
        assert_eq!(handle_method("zterm.exec", json!({ "command": "echo ok" }), &ctx, "0.1.0").await.unwrap()["dryRun"].as_bool(), Some(true));
        assert!(handle_method("zterm.exec", json!({ "command": "rm -rf /" }), &ctx, "0.1.0").await.is_err());
        assert_eq!(handle_method("zterm.peer_exec", json!({ "machine": "vps1", "command": "uname" }), &ctx, "0.1.0").await.unwrap()["ok"].as_bool(), Some(true));
        assert_eq!(handle_method("zterm.deliveries", json!({}), &ctx, "0.1.0").await.unwrap()["kind"].as_str(), Some("deliveries"));
    }
}
