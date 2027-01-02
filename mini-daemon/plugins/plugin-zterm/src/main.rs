//! Plane 4 — Thin CLI Bridge Sidecar: `plugin-zterm`.
//!
//! Wraps the `zterm` CLI (`HA_ZTERM_BIN` -> `~/.local/bin/zterm` -> `PATH/zterm`) via
//! `tokio::process::Command` with timeout and structured JSON output.
//! Preserves unconditional host safety red-lines and deterministic hermetic mode.

use mini_config::{PluginKind, PluginRiskTier};
use plugin_common::{
    build_meta, is_dangerous_command, is_hermetic_mode, locate_cli_binary, opt_str, opt_u64,
    run_cli_capture, run_sidecar_server, FnSidecarService, RpcServiceError, SidecarCallContext,
    SidecarTransportConfig,
};
use serde_json::{json, Value};
use std::path::PathBuf;

fn locate_zterm_binary() -> Option<PathBuf> {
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

async fn run_zterm(args: &[String], timeout_ms: u64) -> Result<Value, RpcServiceError> {
    let bin = locate_zterm_binary().ok_or_else(|| {
        RpcServiceError::internal("zterm CLI binary not found (set HA_ZTERM_BIN or install ~/.local/bin/zterm)")
    })?;
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (ok, exit_code, stdout, stderr) = run_cli_capture(&bin, &arg_refs, timeout_ms).await?;
    let data = serde_json::from_str::<Value>(&stdout).unwrap_or(Value::Null);
    Ok(json!({
        "ok": ok,
        "exitCode": exit_code,
        "binary": bin.display().to_string(),
        "args": args,
        "stdout": stdout,
        "stderr": stderr,
        "data": data,
    }))
}

fn push_flag(args: &mut Vec<String>, flag: &str, value: Option<&str>) {
    if let Some(val) = value {
        args.push(flag.to_string());
        args.push(val.to_string());
    }
}

#[derive(Clone, Copy)]
enum ZtermMethod {
    Status,
    Devices,
    Sessions,
    CreateSession,
    CloseSession,
    Exec,
    HubUpload,
    HubDownload,
    Targets,
    Deliveries,
    FileHub,
    Login,
    Logout,
}

// @table:protocols object=ZtermMethod module=plugin_zterm dir=in
const ZTERM_METHOD_TABLE: &[(&str, ZtermMethod)] = &[
    ("zterm.status", ZtermMethod::Status),
    ("zterm.devices", ZtermMethod::Devices),
    ("zterm.machines", ZtermMethod::Devices),
    ("zterm.sessions", ZtermMethod::Sessions),
    ("zterm.create_session", ZtermMethod::CreateSession),
    ("zterm.close_session", ZtermMethod::CloseSession),
    ("zterm.exec", ZtermMethod::Exec),
    ("zterm.peer_exec", ZtermMethod::Exec),
    ("zterm.hub_upload", ZtermMethod::HubUpload),
    ("zterm.deliver", ZtermMethod::HubUpload),
    ("zterm.hub_download", ZtermMethod::HubDownload),
    ("zterm.hub_pull", ZtermMethod::HubDownload),
    ("zterm.targets", ZtermMethod::Targets),
    ("zterm.deliveries", ZtermMethod::Deliveries),
    ("zterm.file_hub", ZtermMethod::FileHub),
    ("zterm.login", ZtermMethod::Login),
    ("zterm.logout", ZtermMethod::Logout),
];

async fn handle_method(
    method: &str,
    params: Value,
    ctx: &SidecarCallContext,
    version: &str,
) -> Result<Value, RpcServiceError> {
    let hermetic = is_hermetic_mode(&params, ctx);
    let timeout_ms = opt_u64(&params, "timeoutMs").unwrap_or(30_000);
    let Some((_, action)) = plugin_common::find_rule(ZTERM_METHOD_TABLE, |(m, _)| *m == method)
        .map_err(|e| RpcServiceError::internal(format!("zterm method table error: {e}")))?
    else {
        return Err(RpcServiceError::method_not_found("plugin-zterm", method));
    };

    match action {
        ZtermMethod::Status => {
            let bin = locate_zterm_binary();
            Ok(json!({
                "ok": true,
                "plugin": "zterm",
                "pluginVersion": version,
                "mode": if hermetic { ctx.rehearsal_mode.as_deref().unwrap_or("hermetic") } else { "live" },
                "hermeticMode": hermetic,
                "binaryAvailable": bin.is_some(),
                "binaryPath": bin.as_ref().map(|p| p.display().to_string()),
                "rehearsalMode": ctx.rehearsal_mode,
            }))
        }
        ZtermMethod::Devices => {
            if hermetic {
                return Ok(json!({
                    "ok": true,
                    "pluginVersion": version,
                    "mode": "hermetic",
                    "devices": [{ "id": "local", "name": "local-mac", "status": "online" }],
                    "machines": [{ "id": "local", "name": "local-mac", "status": "online" }],
                }));
            }
            let args = vec!["list".to_string(), "--json".to_string()];
            run_zterm(&args, timeout_ms).await
        }
        ZtermMethod::Sessions => {
            if hermetic {
                return Ok(json!({ "ok": true, "mode": "hermetic", "sessions": [] }));
            }
            let mut args = vec!["session".to_string(), "list".to_string()];
            push_flag(&mut args, "--device", opt_str(&params, "device").or_else(|| opt_str(&params, "machine")));
            args.push("--json".to_string());
            run_zterm(&args, timeout_ms).await
        }
        ZtermMethod::CreateSession => {
            let device = opt_str(&params, "device")
                .or_else(|| opt_str(&params, "machine"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `device`"))?;
            let session = opt_str(&params, "session")
                .or_else(|| opt_str(&params, "name"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `session`"))?;
            if hermetic {
                return Ok(json!({ "ok": true, "mode": "hermetic", "device": device, "session": session }));
            }
            let mut args = vec![
                "session".to_string(),
                "create".to_string(),
                "--device".to_string(),
                device.to_string(),
                session.to_string(),
            ];
            push_flag(&mut args, "--cwd", opt_str(&params, "cwd"));
            push_flag(&mut args, "--ttl", opt_str(&params, "ttl"));
            run_zterm(&args, timeout_ms).await
        }
        ZtermMethod::CloseSession => {
            let device = opt_str(&params, "device")
                .or_else(|| opt_str(&params, "machine"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `device`"))?;
            let session = opt_str(&params, "session")
                .or_else(|| opt_str(&params, "name"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `session`"))?;
            if hermetic {
                return Ok(json!({ "ok": true, "mode": "hermetic", "device": device, "session": session, "closed": true }));
            }
            let args = vec![
                "session".to_string(),
                "delete".to_string(),
                "--device".to_string(),
                device.to_string(),
                session.to_string(),
            ];
            run_zterm(&args, timeout_ms).await
        }
        ZtermMethod::Exec => {
            let cmd = opt_str(&params, "command")
                .or_else(|| opt_str(&params, "cmd"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `command` parameter"))?;
            if is_dangerous_command(cmd) {
                return Err(RpcServiceError::new(-32010, format!("host safety red-line blocked command: {cmd}")));
            }
            let device = opt_str(&params, "device").or_else(|| opt_str(&params, "machine"));
            if hermetic {
                return Ok(json!({
                    "ok": true,
                    "method": method,
                    "device": device.unwrap_or("local"),
                    "command": cmd,
                    "exitCode": 0,
                    "dryRun": true,
                    "stdout": format!("[zterm-mock:{}] {cmd}", device.unwrap_or("local")),
                    "stderr": "",
                }));
            }
            let mut args = vec!["exec".to_string()];
            push_flag(&mut args, "--device", device);
            push_flag(&mut args, "--session", opt_str(&params, "session"));
            push_flag(&mut args, "--cwd", opt_str(&params, "cwd"));
            if let Some(exec_timeout) = opt_str(&params, "timeout") {
                args.push("--timeout".to_string());
                args.push(exec_timeout.to_string());
            } else {
                args.push("--timeout".to_string());
                args.push(timeout_ms.to_string());
            }
            args.push("--json".to_string());
            args.push("--".to_string());
            args.push(cmd.to_string());
            run_zterm(&args, timeout_ms.saturating_add(2_000)).await
        }
        ZtermMethod::HubUpload => {
            let file_path = opt_str(&params, "file")
                .or_else(|| opt_str(&params, "path"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `file` parameter"))?;
            if hermetic {
                return Ok(json!({ "ok": true, "mode": "hermetic", "file": file_path, "action": "hub_upload" }));
            }
            let mut args = vec!["hub".to_string(), "put".to_string(), file_path.to_string()];
            push_flag(&mut args, "--to", opt_str(&params, "to"));
            push_flag(&mut args, "--route", opt_str(&params, "route"));
            push_flag(&mut args, "--message", opt_str(&params, "message"));
            push_flag(&mut args, "--agent", opt_str(&params, "agent"));
            run_zterm(&args, timeout_ms).await
        }
        ZtermMethod::HubDownload => {
            let item = opt_str(&params, "item")
                .or_else(|| opt_str(&params, "itemId"))
                .or_else(|| opt_str(&params, "fileName"))
                .ok_or_else(|| RpcServiceError::invalid_params("missing `item` parameter"))?;
            if hermetic {
                return Ok(json!({ "ok": true, "mode": "hermetic", "item": item, "action": "hub_download" }));
            }
            let mut args = vec!["hub".to_string(), "get".to_string(), item.to_string()];
            push_flag(&mut args, "--out", opt_str(&params, "out"));
            run_zterm(&args, timeout_ms).await
        }
        kind @ (ZtermMethod::Targets | ZtermMethod::Deliveries | ZtermMethod::FileHub) => {
            let sub = method.strip_prefix("zterm.").unwrap_or("file_hub");
            if hermetic {
                return Ok(json!({ "ok": true, "kind": sub, "items": [], "mode": "hermetic" }));
            }
            let args = match kind {
                ZtermMethod::Deliveries => vec!["deliver".to_string(), "list".to_string(), "--json".to_string()],
                ZtermMethod::FileHub => vec!["hub".to_string(), "list".to_string(), "--json".to_string()],
                _ => vec!["list".to_string(), "--json".to_string()],
            };
            run_zterm(&args, timeout_ms).await
        }
        ZtermMethod::Login => {
            if hermetic {
                return Ok(json!({ "ok": true, "action": "login", "mode": "hermetic" }));
            }
            run_zterm(&["login".to_string()], timeout_ms).await
        }
        ZtermMethod::Logout => {
            if hermetic {
                return Ok(json!({ "ok": true, "action": "logout", "mode": "hermetic" }));
            }
            run_zterm(&["logout".to_string()], timeout_ms).await
        }
    }
}

fn advertised_methods() -> Vec<&'static str> {
    vec![
        "zterm.status", "zterm.devices", "zterm.machines", "zterm.sessions",
        "zterm.exec", "zterm.peer_exec", "zterm.create_session", "zterm.close_session",
        "zterm.hub_upload", "zterm.deliver", "zterm.hub_download", "zterm.hub_pull",
        "zterm.login", "zterm.logout", "zterm.targets", "zterm.deliveries", "zterm.file_hub",
    ]
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let meta = build_meta(
        "plugin-zterm",
        "0.2.0",
        PluginKind::Tool,
        PluginRiskTier::High,
        vec![
            "zterm.status", "zterm.devices", "zterm.sessions", "zterm.exec",
            "zterm.create_session", "zterm.close_session", "zterm.hub_upload", "zterm.hub_download",
        ],
        advertised_methods(),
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
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    #[tokio::test]
    async fn zterm_fake_cli_bridge_and_safety_redline() {
        let tmp = PathBuf::from(format!(
            "/Volumes/extension/tmp/humanagent/plugin-zterm-test-{}",
            std::process::id()
        ));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp).expect("cleanup stale tmp");
        }
        std::fs::create_dir_all(&tmp).expect("mkdir tmp");
        let fake = tmp.join("fake-zterm.sh");
        let script = r#"#!/bin/sh
python3 -c '
import json, sys
print(json.dumps({"ok": True, "argv": sys.argv[1:]}))
' "$@"
"#;
        std::fs::write(&fake, script).expect("write fake cli");
        let mut perms = std::fs::metadata(&fake).expect("stat").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake, perms).expect("chmod");
        std::env::set_var("HA_ZTERM_BIN", &fake);

        let ctx = SidecarCallContext {
            rehearsal_mode: None,
            drain: Arc::new(DrainController::default()),
        };

        let devices = handle_method("zterm.devices", json!({}), &ctx, "0.2.0").await.expect("devices");
        assert_eq!(devices["ok"].as_bool(), Some(true));
        assert_eq!(devices["data"]["argv"], json!(["list", "--json"]));

        let sess = handle_method("zterm.sessions", json!({ "device": "coder2" }), &ctx, "0.2.0").await.expect("sessions");
        assert_eq!(sess["data"]["argv"], json!(["session", "list", "--device", "coder2", "--json"]));

        let created = handle_method(
            "zterm.create_session",
            json!({ "device": "coder2", "session": "agent-a", "cwd": "/opt/app", "ttl": "2h" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("create_session");
        assert_eq!(
            created["data"]["argv"],
            json!(["session", "create", "--device", "coder2", "agent-a", "--cwd", "/opt/app", "--ttl", "2h"])
        );

        let closed = handle_method(
            "zterm.close_session",
            json!({ "device": "coder2", "session": "agent-a" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("close_session");
        assert_eq!(closed["data"]["argv"], json!(["session", "delete", "--device", "coder2", "agent-a"]));

        let exec_res = handle_method(
            "zterm.exec",
            json!({ "device": "coder2", "command": "uname -a", "timeout": "15s" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("exec");
        assert_eq!(
            exec_res["data"]["argv"],
            json!(["exec", "--device", "coder2", "--timeout", "15s", "--json", "--", "uname -a"])
        );

        let up = handle_method(
            "zterm.hub_upload",
            json!({ "file": "/Volumes/extension/tmp/humanagent/a.bin", "to": "coder2", "route": "auto" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("hub_upload");
        assert_eq!(
            up["data"]["argv"],
            json!(["hub", "put", "/Volumes/extension/tmp/humanagent/a.bin", "--to", "coder2", "--route", "auto"])
        );

        let down = handle_method(
            "zterm.hub_download",
            json!({ "item": "item-123", "out": "/Volumes/extension/tmp/humanagent/out" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("hub_download");
        assert_eq!(
            down["data"]["argv"],
            json!(["hub", "get", "item-123", "--out", "/Volumes/extension/tmp/humanagent/out"])
        );

        let methods = advertised_methods();
        assert!(methods.contains(&"zterm.deliver"));
        assert!(methods.contains(&"zterm.hub_pull"));

        let deliver_alias = handle_method(
            "zterm.deliver",
            json!({ "file": "/Volumes/extension/tmp/humanagent/a.bin", "to": "coder2", "route": "auto" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("zterm.deliver");
        assert_eq!(
            deliver_alias["data"]["argv"],
            json!(["hub", "put", "/Volumes/extension/tmp/humanagent/a.bin", "--to", "coder2", "--route", "auto"])
        );

        let pull_alias = handle_method(
            "zterm.hub_pull",
            json!({ "item": "item-123", "out": "/Volumes/extension/tmp/humanagent/out" }),
            &ctx,
            "0.2.0",
        )
        .await
        .expect("zterm.hub_pull");
        assert_eq!(
            pull_alias["data"]["argv"],
            json!(["hub", "get", "item-123", "--out", "/Volumes/extension/tmp/humanagent/out"])
        );

        assert!(handle_method("zterm.exec", json!({ "command": "rm -rf /" }), &ctx, "0.2.0").await.is_err());

        // Live calls must fail honestly when zterm binary is unavailable (no mock leakage).
        let orig_path = std::env::var_os("PATH");
        let orig_home = std::env::var_os("HOME");
        std::env::set_var("HA_ZTERM_BIN", tmp.join("missing-zterm"));
        std::env::set_var("PATH", &tmp);
        std::env::set_var("HOME", &tmp);
        let status = handle_method("zterm.status", json!({}), &ctx, "0.2.0").await.expect("status");
        assert_eq!(status["mode"], "live");
        assert_eq!(status["binaryAvailable"], false);
        assert!(handle_method("zterm.devices", json!({}), &ctx, "0.2.0").await.is_err());
        assert!(handle_method("zterm.exec", json!({ "command": "echo hi" }), &ctx, "0.2.0").await.is_err());
        match orig_path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        match orig_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }

        std::env::remove_var("HA_ZTERM_BIN");
        std::fs::remove_dir_all(&tmp).expect("cleanup tmp");
    }
}
