use super::{ok_json, BoxToolFuture, KernelToolCtx};
use ha_types::DEFAULT_GLOBAL_PROJECT_ID;
use serde_json::{json, Value};

pub(super) fn op_web_search(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let pid = ctx
            .snap
            .project_id
            .as_deref()
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let res = ctx
            .rt
            .execute_web_search(ctx.task_id, pid, &ctx.args.to_value())
            .await;
        if res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            Ok(res.to_string())
        } else {
            Err(res.to_string())
        }
    })
}

pub(super) fn op_web_fetch(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let pid = ctx
            .snap
            .project_id
            .as_deref()
            .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
        let res = ctx
            .rt
            .execute_web_fetch(ctx.task_id, pid, &ctx.args.to_value())
            .await;
        if res.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            Ok(res.to_string())
        } else {
            Err(res.to_string())
        }
    })
}

pub(super) fn op_remote_machines(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let machines = ctx.rt.zterm_list_machines().await;
        let cluster = ctx.rt.cluster_status();
        let vault = ha_operators::vault_op::load_machine_vault(&ctx.rt.config.data_root);
        ok_json(json!({
            "ok": true,
            "zterm": machines,
            "clusterPeers": cluster.peers,
            "vault": ha_operators::vault_op::list_vault_entries_redacted(&vault),
        }))
    })
}

pub(super) fn op_browser_nodes(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move { Ok(ctx.rt.browser_list_nodes().await.to_string()) })
}

pub(super) fn op_browser_op(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let device = ctx.args.alias_str(&["device", "deviceId"]);
        let session_id = ctx
            .args
            .alias_trimmed(&["sessionId", "session_id"])
            .ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    "browser.op requires non-empty `sessionId`",
                )
            })?;
        let op_val = ctx.args.raw("op").cloned().unwrap_or(Value::Null);
        let op: ha_operators::browser_bridge_op::BrowserOpKind = serde_json::from_value(op_val)
            .map_err(|e| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    &format!("invalid browser.op `op`: {e}"),
                )
            })?;
        let req = ha_operators::browser_bridge_op::BrowserOpRequest {
            request_id: format!("bop-{}", uuid::Uuid::new_v4()),
            session_id: session_id.to_string(),
            op,
            url: ctx.args.trimmed("url").map(String::from),
            selector: ctx.args.trimmed("selector").map(String::from),
            text: ctx.args.trimmed("text").map(String::from),
            script: ctx.args.trimmed("script").map(String::from),
            timeout_ms: ctx.args.u64("timeoutMs").filter(|&ms| ms > 0),
            reason: ctx.args.trimmed("reason").map(String::from),
            space_name: ctx.args.trimmed("spaceName").map(String::from),
            cdp_port: ctx
                .args
                .u64("cdpPort")
                .filter(|&p| p > 0 && p <= u16::MAX as u64)
                .map(|p| p as u16),
            requester_device_id: None,
        };
        let resp = ctx.rt.browser_exec(device, req).await?;
        let out = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
        if resp.ok {
            Ok(out)
        } else {
            Err(out)
        }
    })
}

pub(super) fn op_browser_takeover(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let device = ctx.args.alias_str(&["device", "deviceId"]);
        let session_id = ctx
            .args
            .alias_trimmed(&["sessionId", "session_id"])
            .ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    "browser.takeover requires non-empty `sessionId`",
                )
            })?;
        let reason = ctx.args.trimmed_or("reason", "需要人工接管操作");
        let req = ha_operators::browser_bridge_op::BrowserOpRequest {
            request_id: format!("btk-{}", uuid::Uuid::new_v4()),
            session_id: session_id.to_string(),
            op: ha_operators::browser_bridge_op::BrowserOpKind::RequestTakeover,
            url: None,
            selector: None,
            text: None,
            script: None,
            timeout_ms: None,
            reason: Some(reason.to_string()),
            space_name: None,
            cdp_port: None,
            requester_device_id: None,
        };
        let takeover_resp = ctx.rt.browser_exec(device, req).await?;
        if !ctx.args.bool_or("waitForResume", true) {
            return ok_json(&takeover_resp);
        }
        let timeout_sec = ctx.args.u64_or("timeoutSec", 300);
        match ctx
            .rt
            .browser_wait_takeover_resume(session_id, timeout_sec)
            .await
        {
            Ok(resumed) => ok_json(json!({
                "ok": true,
                "status": "resumed_from_human_takeover",
                "takeover": takeover_resp,
                "resumed": resumed,
            })),
            Err(msg) => Err(json!({
                "ok": false,
                "status": "takeover_wait_timeout",
                "takeover": takeover_resp,
                "error": msg,
            })
            .to_string()),
        }
    })
}

pub(super) fn op_remote_exec(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let device = ctx
            .args
            .alias_trimmed(&["device", "deviceId", "nodeId"])
            .unwrap_or("");
        let raw_cmd = ctx.args.alias_trimmed(&["command", "cmd"]).unwrap_or("");
        if device.is_empty() || raw_cmd.is_empty() {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                "remote.exec requires non-empty `device` and `command`",
            ));
        }
        if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(raw_cmd) {
            return Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::SandboxBulkDeleteDenied,
                &format!("turbo safety guard blocked remote command: {reason}"),
            ));
        }
        let managed = ctx.args.bool_or("managed", false);
        let wake_policy_raw = ctx.args.alias_trimmed(&["wakePolicy", "wake_policy"]);
        let wake_policy = ha_operators::fsm::parse_managed_exec_wake_policy(wake_policy_raw)
            .map_err(|e| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    &e,
                )
            })?;
        let use_sudo = ctx.args.alias_bool_or(&["useSudo", "use_sudo"], false);
        let vault = ha_operators::vault_op::load_machine_vault(&ctx.rt.config.data_root);
        let mut secrets: Vec<String> = Vec::new();
        let (effective_cmd, used_vault_sudo) = if use_sudo {
            if let Some(pw) = ha_operators::vault_op::resolve_vault_sudo_password(&vault, device) {
                secrets.push(pw.to_string());
                (
                    ha_operators::vault_op::wrap_command_with_vault_sudo(raw_cmd, pw),
                    true,
                )
            } else {
                let purpose_hint = ctx
                    .args
                    .trimmed("purpose")
                    .map(String::from)
                    .unwrap_or_else(|| {
                        format!(
                            "执行远端提权命令：{}",
                            raw_cmd.chars().take(120).collect::<String>()
                        )
                    });
                ctx.rt.broadcast_update(
                    "vault.credential_required",
                    json!({
                        "deviceKey": device,
                        "machineName": device,
                        "username": ctx.args.str_or("username", "sudo"),
                        "credentialKind": "sudo",
                        "reason": purpose_hint,
                        "taskId": ctx.task_id,
                        "screenshotDataUrl": ctx.args.str("screenshotDataUrl"),
                    }),
                );
                return Err(ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                    &format!(
                        "no sudo password found in local machine vault for `{device}`; UI password vault dialog has been triggered for user input"
                    ),
                ));
            }
        } else {
            (raw_cmd.to_string(), false)
        };
        if managed {
            let timeout_secs = ha_operators::fsm::resolve_managed_exec_timeout_secs(
                None,
                ctx.args.alias_u64(&["timeoutSec", "timeout_sec"]),
            );
            return ctx.rt.spawn_managed_remote_exec(
                ctx.task_id,
                ctx.holder,
                ctx.call,
                device,
                raw_cmd,
                effective_cmd,
                secrets,
                used_vault_sudo,
                wake_policy,
                timeout_secs,
            );
        }
        let timeout_sec = ctx
            .args
            .alias_u64(&["timeoutSec", "timeout_sec"])
            .unwrap_or(60)
            .clamp(5, 300);
        let started = std::time::Instant::now();
        let fut = tokio::process::Command::new("zterm")
            .args([
                "exec",
                "--device",
                device,
                "--",
                "sh",
                "-lc",
                &effective_cmd,
            ])
            .output();
        match tokio::time::timeout(std::time::Duration::from_secs(timeout_sec), fut).await {
            Ok(Ok(out)) => {
                let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
                let stdout = ha_operators::vault_op::redact_secrets_from_output(
                    &String::from_utf8_lossy(&out.stdout),
                    &secret_refs,
                );
                let stderr = ha_operators::vault_op::redact_secrets_from_output(
                    &String::from_utf8_lossy(&out.stderr),
                    &secret_refs,
                );
                let payload = json!({
                    "ok": out.status.success(),
                    "device": device,
                    "usedVaultSudo": used_vault_sudo,
                    "exitCode": out.status.code(),
                    "durationMs": started.elapsed().as_millis() as u64,
                    "stdout": stdout,
                    "stderr": stderr,
                });
                if out.status.success() {
                    ok_json(payload)
                } else {
                    Err(payload.to_string())
                }
            }
            Ok(Err(e)) => Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                &format!("failed to invoke zterm exec on `{device}`: {e}"),
            )),
            Err(_) => Err(ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::OperationFailed,
                &format!("remote.exec on `{device}` timed out after {timeout_sec}s"),
            )),
        }
    })
}

pub(super) fn op_node_upgrade(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let node_id = ctx
            .args
            .alias_trimmed(&["nodeId", "node_id"])
            .ok_or_else(|| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::InvalidInput,
                    "node.upgrade requires `nodeId` (target nodeId or \"all\")",
                )
            })?;
        let force = ctx.args.bool_or("force", true);
        let restart = ctx.args.bool_or("restart", true);
        let only_silent = ctx.args.bool_or("onlySilentPlatforms", true);
        let download_url = ctx.args.str("downloadUrl");
        let version = ctx.args.str("version");
        let base = format!("http://127.0.0.1:{}", ctx.rt.config.port);
        let (url, payload) = if node_id.eq_ignore_ascii_case("all") {
            (
                format!("{base}/api/nodes/upgrade-all"),
                json!({
                    "onlySilentPlatforms": only_silent,
                    "force": force,
                    "restart": restart,
                    "downloadUrl": download_url,
                    "version": version,
                }),
            )
        } else {
            (
                format!("{base}/api/nodes/{node_id}/upgrade"),
                json!({
                    "force": force,
                    "restart": restart,
                    "autoPermissions": true,
                    "downloadUrl": download_url,
                    "version": version,
                }),
            )
        };
        let resp = ctx
            .rt
            .client
            .post(&url)
            .timeout(std::time::Duration::from_secs(150))
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                ha_operators::fsm::format_agent_error(
                    ha_operators::fsm::AgentErrorCode::OperationFailed,
                    &format!("node.upgrade request failed: {e}"),
                )
            })?;
        let status_ok = resp.status().is_success();
        let text = resp.text().await.unwrap_or_default();
        if status_ok {
            Ok(text)
        } else {
            Err(text)
        }
    })
}

pub(super) fn op_vault_request_credential(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let device = ctx
        .args
        .alias_trimmed(&["device", "deviceKey"])
        .ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                "vault.request_credential requires non-empty `device`",
            )
        })?;
    let machine_name = ctx.args.trimmed_or("machineName", device);
    let username = ctx.args.trimmed_or("username", "root");
    let cred_kind = ctx.args.str_or("credentialKind", "login");
    let reason = ctx
        .args
        .str_or("reason", "需要填写该机器的账号与密码以继续执行");
    let mut screenshot_data_url = ctx
        .args
        .trimmed("screenshotDataUrl")
        .filter(|s| s.starts_with("data:image/"))
        .map(String::from);
    if screenshot_data_url.is_none() {
        if let Some(path_str) = ctx.args.trimmed("screenshotPath") {
            if let Ok(bytes) = std::fs::read(path_str) {
                if !bytes.is_empty() && bytes.len() <= 5 * 1024 * 1024 {
                    let ext = std::path::Path::new(path_str)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("png")
                        .to_ascii_lowercase();
                    let mime = match ext.as_str() {
                        "jpg" | "jpeg" => "image/jpeg",
                        "webp" => "image/webp",
                        _ => "image/png",
                    };
                    let b64 = ha_operators::vault_op::encode_base64(&bytes);
                    screenshot_data_url = Some(format!("data:{mime};base64,{b64}"));
                }
            }
        }
    }
    ctx.rt.broadcast_update(
        "vault.credential_required",
        json!({
            "deviceKey": device,
            "machineName": machine_name,
            "username": username,
            "credentialKind": cred_kind,
            "reason": reason,
            "taskId": ctx.task_id,
            "screenshotDataUrl": screenshot_data_url,
        }),
    );
    ok_json(json!({
        "ok": true,
        "prompted": true,
        "deviceKey": device,
        "machineName": machine_name,
        "username": username,
        "credentialKind": cred_kind,
        "hasScreenshot": screenshot_data_url.is_some(),
    }))
}
