use crate::KernelRuntime;
use ha_types::{TaskSnapshot, ToolCall, DEFAULT_GLOBAL_PROJECT_ID};
use serde_json::json;
use std::sync::Arc;

impl KernelRuntime {
    pub(super) async fn handle_edge_tools_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
    ) -> Option<ha_types::ToolResult> {
        let ok = |out: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: true,
            output: out,
            semantic: None,
        };
        let err = |msg: String| ha_types::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: false,
            output: msg,
            semantic: None,
        };
        match call.name.as_str() {
            "web.search" => {
                let pid = snap
                    .project_id
                    .as_deref()
                    .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                let args_val = serde_json::to_value(&call.arguments).unwrap_or_default();
                let res = self.execute_web_search(task_id, pid, &args_val).await;
                let is_ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                if is_ok {
                    Some(ok(res.to_string()))
                } else {
                    Some(err(res.to_string()))
                }
            }
            "web.fetch" => {
                let pid = snap
                    .project_id
                    .as_deref()
                    .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                let args_val = serde_json::to_value(&call.arguments).unwrap_or_default();
                let res = self.execute_web_fetch(task_id, pid, &args_val).await;
                let is_ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                if is_ok {
                    Some(ok(res.to_string()))
                } else {
                    Some(err(res.to_string()))
                }
            }
            "remote.machines" => {
                let machines = self.zterm_list_machines().await;
                let cluster = self.cluster_status();
                let vault = ha_operators::vault_op::load_machine_vault(&self.config.data_root);
                let vault_entries = ha_operators::vault_op::list_vault_entries_redacted(&vault);
                Some(ok(json!({
                    "ok": true,
                    "zterm": machines,
                    "clusterPeers": cluster.peers,
                    "vault": vault_entries,
                })
                .to_string()))
            }
            "browser.nodes" => {
                let nodes = self.browser_list_nodes().await;
                Some(ok(nodes.to_string()))
            }
            "browser.op" => {
                let device = call
                    .arguments
                    .get("device")
                    .or_else(|| call.arguments.get("deviceId"))
                    .and_then(|v| v.as_str());
                let session_id = call
                    .arguments
                    .get("sessionId")
                    .or_else(|| call.arguments.get("session_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if session_id.is_empty() {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        "browser.op requires non-empty `sessionId`",
                    )));
                }
                let op_val = call.arguments.get("op").cloned().unwrap_or(serde_json::Value::Null);
                let op: ha_operators::browser_bridge_op::BrowserOpKind = match serde_json::from_value(op_val) {
                    Ok(o) => o,
                    Err(e) => {
                        return Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            &format!("invalid browser.op `op`: {e}"),
                        )))
                    }
                };
                let non_empty_str = |key: &str| -> Option<String> {
                    call.arguments
                        .get(key)
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                };
                let req = ha_operators::browser_bridge_op::BrowserOpRequest {
                    request_id: format!("bop-{}", uuid::Uuid::new_v4()),
                    session_id: session_id.to_string(),
                    op,
                    url: non_empty_str("url"),
                    selector: non_empty_str("selector"),
                    text: non_empty_str("text"),
                    script: non_empty_str("script"),
                    timeout_ms: call
                        .arguments
                        .get("timeoutMs")
                        .and_then(|v| v.as_u64())
                        .filter(|&ms| ms > 0),
                    reason: non_empty_str("reason"),
                    space_name: non_empty_str("spaceName"),
                    cdp_port: call
                        .arguments
                        .get("cdpPort")
                        .and_then(|v| v.as_u64())
                        .filter(|&p| p > 0 && p <= u16::MAX as u64)
                        .map(|p| p as u16),
                    requester_device_id: None,
                };
                match self.browser_exec(device, req).await {
                    Ok(resp) => {
                        let out = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
                        if resp.ok {
                            Some(ok(out))
                        } else {
                            Some(err(out))
                        }
                    }
                    Err(msg) => Some(err(msg)),
                }
            }
            "browser.takeover" => {
                if !ha_operators::fsm::lookup_role_policy_for_key(
                    holder,
                    snap.subagent_role,
                    snap.is_design_member(),
                )
                .can_use_human_takeover_or_vault
                {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                        "角色边界红线：非显式 Agent（隐式/Worker/巡检/记忆/子 Agent）禁止直接调用 browser.takeover 请求人类接管；请调用 ask.agent 向上游显式 Agent 申请由其发起人工接管。",
                    )));
                }
                let device = call
                    .arguments
                    .get("device")
                    .or_else(|| call.arguments.get("deviceId"))
                    .and_then(|v| v.as_str());
                let session_id = call
                    .arguments
                    .get("sessionId")
                    .or_else(|| call.arguments.get("session_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("需要人工接管操作");
                if session_id.is_empty() {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        "browser.takeover requires non-empty `sessionId`",
                    )));
                }
                let wait_for_resume = call
                    .arguments
                    .get("waitForResume")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let timeout_sec = call
                    .arguments
                    .get("timeoutSec")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(300);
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
                let takeover_resp = match self.browser_exec(device, req).await {
                    Ok(r) => r,
                    Err(msg) => return Some(err(msg)),
                };
                if !wait_for_resume {
                    return Some(ok(serde_json::to_string(&takeover_resp).unwrap_or_else(|_| "{}".into())));
                }
                match self.browser_wait_takeover_resume(session_id, timeout_sec).await {
                    Ok(resumed) => Some(ok(json!({
                        "ok": true,
                        "status": "resumed_from_human_takeover",
                        "takeover": takeover_resp,
                        "resumed": resumed,
                    })
                    .to_string())),
                    Err(msg) => Some(err(json!({
                        "ok": false,
                        "status": "takeover_wait_timeout",
                        "takeover": takeover_resp,
                        "error": msg,
                    })
                    .to_string())),
                }
            }
            "remote.exec" => {
                let device = call
                    .arguments
                    .get("device")
                    .or_else(|| call.arguments.get("deviceId"))
                    .or_else(|| call.arguments.get("nodeId"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                let raw_cmd = call
                    .arguments
                    .get("command")
                    .or_else(|| call.arguments.get("cmd"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if device.is_empty() || raw_cmd.is_empty() {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        "remote.exec requires non-empty `device` and `command`",
                    )));
                }
                if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(raw_cmd) {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::SandboxBulkDeleteDenied,
                        &format!("turbo safety guard blocked remote command: {reason}"),
                    )));
                }
                let use_sudo = call
                    .arguments
                    .get("useSudo")
                    .or_else(|| call.arguments.get("use_sudo"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let vault = ha_operators::vault_op::load_machine_vault(&self.config.data_root);
                let mut secrets: Vec<String> = Vec::new();
                let (effective_cmd, used_vault_sudo) = if use_sudo {
                    if let Some(pw) = ha_operators::vault_op::resolve_vault_sudo_password(&vault, device) {
                        secrets.push(pw.to_string());
                        (
                            ha_operators::vault_op::wrap_command_with_vault_sudo(raw_cmd, pw),
                            true,
                        )
                    } else {
                        let purpose_hint = call
                            .arguments
                            .get("purpose")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("执行远端提权命令：{}", raw_cmd.chars().take(120).collect::<String>()));
                        let screenshot_url = call
                            .arguments
                            .get("screenshotDataUrl")
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string);
                        self.broadcast_update(
                            "vault.credential_required",
                            json!({
                                "deviceKey": device,
                                "machineName": device,
                                "username": call.arguments.get("username").and_then(|v| v.as_str()).unwrap_or("sudo"),
                                "credentialKind": "sudo",
                                "reason": purpose_hint,
                                "taskId": task_id,
                                "screenshotDataUrl": screenshot_url,
                            }),
                        );
                        return Some(err(ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::OperationFailed,
                            &format!(
                                "no sudo password found in local machine vault for `{device}`; UI password vault dialog has been triggered for user input"
                            ),
                        )));
                    }
                } else {
                    (raw_cmd.to_string(), false)
                };
                let timeout_sec = call
                    .arguments
                    .get("timeoutSec")
                    .or_else(|| call.arguments.get("timeout_sec"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(60)
                    .clamp(5, 300);
                let started = std::time::Instant::now();
                let fut = tokio::process::Command::new("zterm")
                    .args(["exec", "--device", device, "--", "sh", "-lc", &effective_cmd])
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
                            Some(ok(payload.to_string()))
                        } else {
                            Some(err(payload.to_string()))
                        }
                    }
                    Ok(Err(e)) => Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("failed to invoke zterm exec on `{device}`: {e}"),
                    ))),
                    Err(_) => Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("remote.exec on `{device}` timed out after {timeout_sec}s"),
                    ))),
                }
            }
            "node.upgrade" => {
                let node_id = call
                    .arguments
                    .get("nodeId")
                    .or_else(|| call.arguments.get("node_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if node_id.is_empty() {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        "node.upgrade requires `nodeId` (target nodeId or \"all\")",
                    )));
                }
                let force = call.arguments.get("force").and_then(|v| v.as_bool()).unwrap_or(true);
                let restart = call.arguments.get("restart").and_then(|v| v.as_bool()).unwrap_or(true);
                let only_silent = call
                    .arguments
                    .get("onlySilentPlatforms")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let download_url = call.arguments.get("downloadUrl").and_then(|v| v.as_str());
                let version = call.arguments.get("version").and_then(|v| v.as_str());
                let base = format!("http://127.0.0.1:{}", self.config.port);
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
                match self
                    .client
                    .post(&url)
                    .timeout(std::time::Duration::from_secs(150))
                    .json(&payload)
                    .send()
                    .await
                {
                    Ok(resp) => {
                        let status_ok = resp.status().is_success();
                        let text = resp.text().await.unwrap_or_default();
                        if status_ok {
                            Some(ok(text))
                        } else {
                            Some(err(text))
                        }
                    }
                    Err(e) => Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::OperationFailed,
                        &format!("node.upgrade request failed: {e}"),
                    ))),
                }
            }
            "vault.request_credential" => {
                if !ha_operators::fsm::lookup_role_policy_for_key(
                    holder,
                    snap.subagent_role,
                    snap.is_design_member(),
                )
                .can_use_human_takeover_or_vault
                {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::RoleToolNotAllowed,
                        "角色边界红线：非显式 Agent（隐式/Worker/巡检/记忆/子 Agent）禁止直接调用 vault.request_credential 向人类索要凭据；请调用 ask.agent 向上游显式 Agent 申请由其发起凭据请求。",
                    )));
                }
                let device = call
                    .arguments
                    .get("device")
                    .or_else(|| call.arguments.get("deviceKey"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if device.is_empty() {
                    return Some(err(ha_operators::fsm::format_agent_error(
                        ha_operators::fsm::AgentErrorCode::InvalidInput,
                        "vault.request_credential requires non-empty `device`",
                    )));
                }
                let machine_name = call
                    .arguments
                    .get("machineName")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(device);
                let username = call
                    .arguments
                    .get("username")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("root");
                let cred_kind = call
                    .arguments
                    .get("credentialKind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("login");
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("需要填写该机器的账号与密码以继续执行");
                let mut screenshot_data_url = call
                    .arguments
                    .get("screenshotDataUrl")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| s.starts_with("data:image/"))
                    .map(ToString::to_string);
                if screenshot_data_url.is_none() {
                    if let Some(path_str) = call
                        .arguments
                        .get("screenshotPath")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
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
                let payload = json!({
                    "deviceKey": device,
                    "machineName": machine_name,
                    "username": username,
                    "credentialKind": cred_kind,
                    "reason": reason,
                    "taskId": task_id,
                    "screenshotDataUrl": screenshot_data_url,
                });
                self.broadcast_update("vault.credential_required", payload.clone());
                Some(ok(json!({
                    "ok": true,
                    "prompted": true,
                    "deviceKey": device,
                    "machineName": machine_name,
                    "username": username,
                    "credentialKind": cred_kind,
                    "hasScreenshot": screenshot_data_url.is_some(),
                })
                .to_string()))
            }
            _ => None,
        }
    }
}
