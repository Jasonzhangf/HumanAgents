use crate::KernelRuntime;
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::task_ops::{task_close_op, task_handoff_op, TaskCreateInput};
use ha_types::{
    CompressedCheckpoint, FileChangeRecord, TaskSnapshot,
    TaskStage, ToolCall, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use serde_json::json;
use std::sync::Arc;

/// Inspect the target project's `AGENTS.md` at Big Ticket dispatch time and automatically
/// append any project-mandated delivery gates (Git merge/push, E2E verification, and
/// code/architecture review) that are not yet stated in the directive.
// Project rules are loaded once into the frozen static system prompt (AGENTS.md + Skills);
// never patch-rewrite or mutate user/agent directives at dispatch time.

impl KernelRuntime {
    pub async fn handle_kernel_tool(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        call: &ToolCall,
        turn_file_changes: &[FileChangeRecord],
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
                    return Some(err("browser.op requires non-empty `sessionId`".into()));
                }
                let op_val = call.arguments.get("op").cloned().unwrap_or(serde_json::Value::Null);
                let op: ha_operators::browser_bridge_op::BrowserOpKind = match serde_json::from_value(op_val) {
                    Ok(o) => o,
                    Err(e) => return Some(err(format!("invalid browser.op `op`: {e}"))),
                };
                let req = ha_operators::browser_bridge_op::BrowserOpRequest {
                    request_id: format!("bop-{}", uuid::Uuid::new_v4()),
                    session_id: session_id.to_string(),
                    op,
                    url: call.arguments.get("url").and_then(|v| v.as_str()).map(String::from),
                    selector: call.arguments.get("selector").and_then(|v| v.as_str()).map(String::from),
                    text: call.arguments.get("text").and_then(|v| v.as_str()).map(String::from),
                    script: call.arguments.get("script").and_then(|v| v.as_str()).map(String::from),
                    timeout_ms: call.arguments.get("timeoutMs").and_then(|v| v.as_u64()),
                    reason: call.arguments.get("reason").and_then(|v| v.as_str()).map(String::from),
                    space_name: call.arguments.get("spaceName").and_then(|v| v.as_str()).map(String::from),
                    cdp_port: call.arguments.get("cdpPort").and_then(|v| v.as_u64()).map(|p| p as u16),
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
                    return Some(err("browser.takeover requires non-empty `sessionId`".into()));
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
                    return Some(err("remote.exec requires non-empty `device` and `command`".into()));
                }
                if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(raw_cmd) {
                    return Some(err(format!("turbo safety guard blocked remote command: {reason}")));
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
                        return Some(err(format!(
                            "no sudo password found in local machine vault for `{device}`; UI password vault dialog has been triggered for user input"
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
                    Ok(Err(e)) => Some(err(format!("failed to invoke zterm exec on `{device}`: {e}"))),
                    Err(_) => Some(err(format!(
                        "remote.exec on `{device}` timed out after {timeout_sec}s"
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
                    return Some(err("node.upgrade requires `nodeId` (target nodeId or \"all\")".into()));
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
                    Err(e) => Some(err(format!("node.upgrade request failed: {e}"))),
                }
            }
            "vault.request_credential" => {
                let device = call
                    .arguments
                    .get("device")
                    .or_else(|| call.arguments.get("deviceKey"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if device.is_empty() {
                    return Some(err("vault.request_credential requires non-empty `device`".into()));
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
            "timer.schedule" => {
                let delay_secs = call
                    .arguments
                    .get("delaySecs")
                    .or_else(|| call.arguments.get("delay_secs"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(180);
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("定时唤醒复查");
                let target_tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .or_else(|| Some(task_id.to_string()));
                let rec = self.schedule_timer(holder, target_tid, delay_secs, reason);
                Some(ok(json!(rec).to_string()))
            }
            "patrol.status" => {
                let subs = self.list_patrol_subscriptions();
                let report = self.inspect_task_anomalies();
                Some(ok(json!({ "subscriptions": subs, "anomalyReport": report }).to_string()))
            }
            "patrol.subscribe" => {
                let interval_secs = call
                    .arguments
                    .get("intervalSecs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(120);
                let task_ids = call
                    .arguments
                    .get("taskIds")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
                    .unwrap_or_default();
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("监控派发子任务状态");
                let sub = self.subscribe_patrol(holder, interval_secs, task_ids, reason);
                Some(ok(json!(sub).to_string()))
            }
            "patrol.unsubscribe" => {
                let sid = call
                    .arguments
                    .get("subscriptionId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let removed = self.unsubscribe_patrol(sid);
                Some(ok(json!({ "ok": removed, "subscriptionId": sid }).to_string()))
            }
            "patrol.create" => {
                let title = call.arguments.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let description = call.arguments.get("description").and_then(|v| v.as_str()).unwrap_or("");
                let check_prompt = call.arguments.get("checkPrompt").and_then(|v| v.as_str()).unwrap_or("");
                let project_id = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(snap.project_id.as_deref())
                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
                    .to_string();
                let deliver_to = call
                    .arguments
                    .get("deliverToAgentKey")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                let enabled = call.arguments.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                let args_val = serde_json::to_value(&call.arguments).unwrap_or_default();
                match crate::patrol_jobs::parse_schedule_from_json(&args_val) {
                    Ok(schedule) => match self.create_patrol_job(crate::patrol_jobs::CreatePatrolJobParams {
                        project_id,
                        title: title.to_string(),
                        description: description.to_string(),
                        check_prompt: check_prompt.to_string(),
                        schedule,
                        deliver_to_agent_key: deliver_to,
                        created_by_agent: holder.to_string(),
                        enabled,
                    }) {
                        Ok(job) => Some(ok(json!({ "ok": true, "job": job }).to_string())),
                        Err(e) => Some(err(e.to_string())),
                    },
                    Err(e) => Some(err(e)),
                }
            }
            "patrol.list" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                let jobs = self.list_patrol_jobs(pid);
                Some(ok(json!({ "ok": true, "jobs": jobs }).to_string()))
            }
            "patrol.update" => {
                let jid = call.arguments.get("jobId").and_then(|v| v.as_str()).unwrap_or("");
                let has_schedule_field = call.arguments.get("scheduleKind").is_some()
                    || call.arguments.get("intervalMinutes").is_some()
                    || call.arguments.get("timeOfDay").is_some()
                    || call.arguments.get("weekdays").is_some()
                    || call.arguments.get("timezone").is_some()
                    || call.arguments.get("schedule").is_some();
                let schedule_opt = if has_schedule_field {
                    let args_val = serde_json::to_value(&call.arguments).unwrap_or_default();
                match crate::patrol_jobs::parse_schedule_from_json(&args_val) {
                        Ok(s) => Some(s),
                        Err(e) => return Some(err(e)),
                    }
                } else {
                    None
                };
                match self.update_patrol_job(
                    jid,
                    crate::patrol_jobs::UpdatePatrolJobParams {
                        title: call.arguments.get("title").and_then(|v| v.as_str()).map(ToString::to_string),
                        description: call.arguments.get("description").and_then(|v| v.as_str()).map(ToString::to_string),
                        check_prompt: call.arguments.get("checkPrompt").and_then(|v| v.as_str()).map(ToString::to_string),
                        schedule: schedule_opt,
                        deliver_to_agent_key: call.arguments.get("deliverToAgentKey").and_then(|v| v.as_str()).map(ToString::to_string),
                        enabled: call.arguments.get("enabled").and_then(|v| v.as_bool()),
                    },
                ) {
                    Ok(job) => Some(ok(json!({ "ok": true, "job": job }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "patrol.delete" => {
                let jid = call.arguments.get("jobId").and_then(|v| v.as_str()).unwrap_or("");
                match self.delete_patrol_job(jid) {
                    Ok(_) => Some(ok(json!({ "ok": true, "deletedJobId": jid }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "patrol.trigger" => {
                let jid = call.arguments.get("jobId").and_then(|v| v.as_str()).unwrap_or("");
                match self.trigger_patrol_job(jid, true) {
                    Ok(v) => Some(ok(v.to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "scope.status" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                Some(ok(self.scope_status(holder, pid).to_string()))
            }
            "board.read" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                Some(ok(self.unified_state_snapshot(holder, pid).to_string()))
            }
            "session.list" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                Some(ok(self.list_agent_sessions_summary(holder, pid).to_string()))
            }
            "checkpoint.search" => {
                let kw = call.arguments.get("keyword").and_then(|v| v.as_str());
                let before = call.arguments.get("before").and_then(|v| v.as_str());
                let on_date = call.arguments.get("onDate").and_then(|v| v.as_str());
                let sort_asc = call.arguments.get("sort").and_then(|v| v.as_str()) == Some("asc");
                let results = self.search_checkpoints(Some(holder), kw, before, on_date, sort_asc);
                Some(ok(json!({ "count": results.len(), "checkpoints": results }).to_string()))
            }
            "checkpoint.edit" => {
                let tid = call.arguments.get("taskId").and_then(|v| v.as_str()).unwrap_or(task_id);
                let cid = call.arguments.get("checkpointId").and_then(|v| v.as_str()).unwrap_or("");
                let title = call.arguments.get("title").and_then(|v| v.as_str());
                let summary = call.arguments.get("summary").and_then(|v| v.as_str());
                let detail = call.arguments.get("detail").and_then(|v| v.as_str());
                match self.edit_checkpoint(tid, cid, title, summary, detail) {
                    Ok(t) => Some(ok(json!({ "edited": true, "taskId": t.snapshot.task_id }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "checkpoint.prune" => {
                let ids: Vec<String> = call
                    .arguments
                    .get("checkpointIds")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
                    .unwrap_or_default();
                let kw = call.arguments.get("keyword").and_then(|v| v.as_str());
                let before = call.arguments.get("before").and_then(|v| v.as_str());
                let on_date = call.arguments.get("onDate").and_then(|v| v.as_str());
                let dry_run = call.arguments.get("dryRun").and_then(|v| v.as_bool()).unwrap_or(false);
                let res = self.prune_checkpoints(Some(holder), &ids, kw, before, on_date, dry_run);
                Some(ok(res.to_string()))
            }
            "checkpoint.read" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let layers = self.store.get_checkpoint_index_layers(tid);
                let ckpts = self
                    .get_task(tid)
                    .map(|t| t.snapshot.checkpoints)
                    .unwrap_or_default();
                Some(ok(
                    json!({ "taskId": tid, "indexLayers": layers, "checkpoints": ckpts }).to_string(),
                ))
            }
            "task.inspect" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                match self.get_task(tid) {
                    Some(t) => Some(ok(json!(t).to_string())),
                    None => Some(err(format!("unknown task: {tid}"))),
                }
            }
            "qqbot.send" => {
                let text = call.arguments.get("text").and_then(|v| v.as_str());
                let image_path = call.arguments.get("imagePath").and_then(|v| v.as_str());
                let file_path = call.arguments.get("filePath").and_then(|v| v.as_str());
                let file_name = call.arguments.get("fileName").and_then(|v| v.as_str());
                match self.qqbot_send(text, image_path, file_path, file_name).await {
                    Ok(v) => Some(ok(v.to_string())),
                    Err(e) => Some(err(format!("qqbot.send 失败：{e}"))),
                }
            }
            "workspace.create" => {
                if ha_types::ConsoleAgentRole::from_agent_key(holder) != ha_types::ConsoleAgentRole::Ceo {
                    return Some(err(format!(
                        "角色边界拒绝：仅本地 CEO（{}）有权调用 workspace.create 创建工作区。",
                        ha_types::DEFAULT_CEO_AGENT_KEY
                    )));
                }
                let raw_cwd = call
                    .arguments
                    .get("cwd")
                    .or_else(|| call.arguments.get("rootPath"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_cwd.is_empty() {
                    return Some(err("workspace.create 必须提供非空 cwd 目录路径。".to_string()));
                }
                let name = call
                    .arguments
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let project_name = call
                    .arguments
                    .get("projectName")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let create_if_missing = call
                    .arguments
                    .get("createIfMissing")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let machine_id = call
                    .arguments
                    .get("machineId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "local")
                    .map(ToString::to_string);
                let machine_name = call
                    .arguments
                    .get("machineName")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);

                if machine_id.is_none() {
                    let path = std::path::Path::new(raw_cwd);
                    if !path.exists() {
                        if create_if_missing {
                            if let Err(e) = std::fs::create_dir_all(path) {
                                return Some(err(format!(
                                    "创建本地目录失败（{raw_cwd}）：{e}"
                                )));
                            }
                        } else {
                            return Some(err(format!(
                                "本地目录不存在：{raw_cwd}（如需自动建目录，请传 createIfMissing=true）"
                            )));
                        }
                    } else if !path.is_dir() {
                        return Some(err(format!("指定路径不是目录：{raw_cwd}")));
                    }
                }

                // Idempotent lookup: if a workspace with the exact same (cwd, machineId) already exists, return it.
                let existing = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.workspaces
                        .workspaces
                        .iter()
                        .find(|w| w.cwd.trim() == raw_cwd && w.machine_id == machine_id)
                        .cloned()
                };
                if let Some(ws) = existing {
                    let remote_sync = if let Some(ref remote_id) = ws.machine_id {
                        Some(
                            self.sync_workspace_to_remote_node(remote_id, &ws, create_if_missing)
                                .await,
                        )
                    } else {
                        None
                    };
                    let proj_id = ws.projects.first().map(|p| p.id.clone());
                    let explicit_key = proj_id
                        .as_deref()
                        .map(|pid| ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Explicit));
                    return Some(ok(json!({
                        "ok": true,
                        "alreadyExists": true,
                        "workspace": ws,
                        "projectId": proj_id,
                        "explicitAgentKey": explicit_key,
                        "remoteSync": remote_sync,
                    })
                    .to_string()));
                }

                let mut ws = self.create_workspace_with_machine(
                    name,
                    raw_cwd,
                    machine_id.clone(),
                    machine_name,
                );
                if let (Some(pname), Some(first_proj)) = (project_name, ws.projects.first()) {
                    if let Ok(updated_proj) = self.update_project(&first_proj.id, Some(pname), None) {
                        if let Some(p0) = ws.projects.first_mut() {
                            *p0 = updated_proj;
                        }
                    }
                }
                let remote_sync = if let Some(ref remote_id) = machine_id {
                    Some(
                        self.sync_workspace_to_remote_node(remote_id, &ws, create_if_missing)
                            .await,
                    )
                } else {
                    None
                };
                let proj_id = ws.projects.first().map(|p| p.id.clone());
                let explicit_key = proj_id
                    .as_deref()
                    .map(|pid| ha_types::agent_key_for_project(&pid, ha_types::ConsoleAgentRole::Explicit));
                self.broadcast_update(
                    "workspaces.updated",
                    json!({ "workspaceId": ws.id, "machineId": ws.machine_id }),
                );
                self.record_dispatch_event(
                    task_id,
                    None,
                    None,
                    holder,
                    explicit_key.as_deref(),
                    None,
                    None,
                    "workspace.create",
                    "created",
                    None,
                    Some(&format!("{} ({})", ws.name, ws.cwd)),
                );
                Some(ok(json!({
                    "ok": true,
                    "alreadyExists": false,
                    "workspace": ws,
                    "projectId": proj_id,
                    "explicitAgentKey": explicit_key,
                    "remoteSync": remote_sync,
                })
                .to_string()))
            }
            "task.create" => {
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("子任务")
                    .to_string();
                let directive = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let raw_target = call
                    .arguments
                    .get("toAgentKey")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| holder.to_string());
                let raw_role = ha_types::ConsoleAgentRole::from_agent_key(&raw_target);
                let caller_proj = ha_types::project_id_from_agent_key(holder);
                let target_pid_str = ha_types::project_id_from_agent_key(&raw_target);
                let is_cross_project = !target_pid_str.is_empty() && target_pid_str != caller_proj;
                if is_cross_project {
                    if !self.project_exists(target_pid_str) {
                        return Some(err(format!(
                            "目标项目不存在：{target_pid_str}，拒绝跨项目派发（请先通过 scope.status 核对已注册项目）"
                        )));
                    }
                    if raw_role == ha_types::ConsoleAgentRole::Implicit {
                        let explicit_key = ha_types::agent_key_for_project(
                            target_pid_str,
                            ha_types::ConsoleAgentRole::Explicit,
                        );
                        return Some(err(format!(
                            "跨项目封装红线：外部禁止直接访问或派发其他项目的隐式 Agent（{raw_target}）。请挂单到目标项目的显式 Agent（{explicit_key}）或使用 ticket.create，由对方显式 Agent 自行内部派发。"
                        )));
                    }
                }
                let target_proj_id = if !target_pid_str.is_empty() && !ha_types::is_global_project(target_pid_str) {
                    Some(target_pid_str.to_string())
                } else {
                    snap.project_id.clone()
                };
                let target_cwd = if is_cross_project {
                    self.find_project_cwd(target_pid_str)
                } else {
                    target_proj_id
                        .as_deref()
                        .and_then(|pid| self.find_project_cwd(pid))
                        .or_else(|| snap.workspace_cwd.clone())
                };
                let (creator_key, to_agent) = if is_cross_project {
                    // Cross-project dispatch always lands on the target project's Explicit agent
                    // while preserving the true caller (`holder`) as `creator_id` for return handoff.
                    let target_explicit = ha_types::agent_key_for_project(
                        target_pid_str,
                        ha_types::ConsoleAgentRole::Explicit,
                    );
                    let caller_label = ha_types::display_name_for_agent_key(holder);
                    self.append_chat(
                        "user",
                        &format!("[来自 {caller_label} 跨项目挂单] {directive}"),
                        Some(&target_explicit),
                        None,
                        &[],
                    );
                    (holder.to_string(), Some(target_explicit))
                } else {
                    let eff_agent = if matches!(raw_role, ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit) {
                        ha_types::sibling_agent_key(&raw_target, ha_types::ConsoleAgentRole::Implicit)
                    } else {
                        raw_target
                    };
                    (holder.to_string(), Some(eff_agent))
                };
                let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                if snap.subagent_role.is_some() {
                    return Some(err(
                        "叶子执行者边界红线：worker / planner / reviewer 属于叶子执行角色，不走三段式编排，严禁再调用 task.create 派生 sub-worker。请直接完成当前受托任务并通过 turn.end 交回隐式编排 Agent。".to_string(),
                    ));
                }
                if is_cross_project
                    && caller_role == ha_types::ConsoleAgentRole::Implicit
                    && !ha_types::is_global_project(caller_proj)
                {
                    return Some(err(
                        "跨项目元任务递归拦截：禁止在业务执行线（implicit / subagent）内跨项目递归派发子任务。如遇其他项目或框架问题，请先用 bug.create 记录（非 P0/P1 不阻断主线）；确属 P0/P1 阻断时请直接上报 Explicit / CEO 裁决，严禁把旁支问题挂入当前业务任务树。".to_string(),
                    ));
                }
                // Subtask nesting depth circuit breaker (prevents unbounded .1.2.3.4.5 trees):
                let ancestor_depth = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    let mut depth = 0usize;
                    let mut cur = snap.parent_task_id.as_deref();
                    let mut guard = 0usize;
                    while let Some(pid) = cur {
                        depth += 1;
                        guard += 1;
                        if guard > 16 {
                            break;
                        }
                        cur = st
                            .tasks
                            .get(pid)
                            .and_then(|t| t.parent_task_id.as_deref());
                    }
                    depth
                };
                if ancestor_depth >= ha_types::MAX_SUBTASK_DEPTH {
                    return Some(err(format!(
                        "子任务嵌套深度熔断（当前深度 {ancestor_depth} 已达上限 {}）：禁止继续向下递归拆分子任务。请遵循最小必要性直接在本层完成主线目标，或上报父级裁决。",
                        ha_types::MAX_SUBTASK_DEPTH
                    )));
                }
                let raw_subagent_role = call
                    .arguments
                    .get("subagentRole")
                    .or_else(|| call.arguments.get("subagent_role"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let depends_on: Vec<String> = call
                    .arguments
                    .get("dependsOn")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let write_scope: Vec<String> = call
                    .arguments
                    .get("writeScope")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                if matches!(caller_role, ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo)
                    && !is_cross_project
                {
                    let implicit_key = ha_types::sibling_agent_key(holder, ha_types::ConsoleAgentRole::Implicit);
                    if raw_subagent_role.is_some() || !depends_on.is_empty() || !write_scope.is_empty() {
                        return Some(err(format!(
                            "角色边界红线：显式 Agent / CEO 禁止直接派发 subagent（subagentRole）或自行拆解并发子任务（dependsOn/writeScope）。请将完整目标直接派发给本项目的隐式编排 Agent（{implicit_key}），由隐式 Agent 统一负责多并发拆派与子任务编排。"
                        )));
                    }
                    // Explicit/CEO acts as a concurrent multi-request router: do NOT block
                    // dispatching additional independent tasks to `:implicit` while earlier
                    // tasks are still running (duplicate titles remain guarded below).
                }
                let parsed_subagent_role: Option<ha_types::SubagentRole> = raw_subagent_role
                    .and_then(|s| serde_json::from_value(serde_json::Value::String(s.to_lowercase())).ok());
                if caller_role == ha_types::ConsoleAgentRole::Implicit
                    && !is_cross_project
                    && parsed_subagent_role.is_none()
                {
                    return Some(err(
                        "角色声明缺失：隐式编排 Agent 派发项目内子任务必须显式指定 subagentRole=\"planner\" | \"worker\" | \"reviewer\"（禁止创建无角色子任务，否则会丢失只读/审查身份并无法铸造 ReviewReceipt）。请补齐 subagentRole 后重新调用 task.create。".to_string(),
                    ));
                }
                // Single-Dispatch Forward-Completion Guard: never dispatch a duplicate live copy
                // of the same logical task (same normalized title in the same project scope).
                let norm_title = title.trim().to_lowercase();
                if !norm_title.is_empty() {
                    let dup_existing = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks
                            .values()
                            .find(|t| {
                                !t.archived
                                    && t.stage != Some(TaskStage::Closed)
                                    && matches!(
                                        t.status,
                                        ha_types::TaskStatus::Created
                                            | ha_types::TaskStatus::Queued
                                            | ha_types::TaskStatus::Running
                                            | ha_types::TaskStatus::Waiting
                                            | ha_types::TaskStatus::Blocked
                                    )
                                    && t.project_id == target_proj_id
                                    && t.title.trim().to_lowercase() == norm_title
                            })
                            .map(|t| (t.task_id.clone(), t.title.clone()))
                    };
                    if let Some((dup_id, dup_title)) = dup_existing {
                        return Some(err(format!(
                            "防重复派发拦截：相同目标的在途任务已存在（{dup_id}：「{dup_title}」）。一个任务严禁派发两次；即使原派发路径属于历史遗留，只要方向正确就让现有任务继续往前执行完毕，下一次再按新路径派发。"
                        )));
                    }
                }
                // Mint a hierarchical Ticket / Sub-Ticket for every dispatch so the full chain
                // (`tkt-0001` -> `tkt-0001.1` -> `tkt-0001.1.1`) is deterministically coded and
                // every returned summary flows strictly back to its issuer.
                let dispatch_proj = target_proj_id
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                let assignee_str = to_agent
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY);
                let mut effective_directive = directive;
                let raw_gate_tier = call
                    .arguments
                    .get("gateTier")
                    .or_else(|| call.arguments.get("taskTier"))
                    .or_else(|| call.arguments.get("complexity"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let splitter_marked_fast = matches!(
                    raw_gate_tier.as_deref(),
                    Some("fast") | Some("simple") | Some("small") | Some("minor") | Some("light")
                );
                let parsed_task_kind = if splitter_marked_fast {
                    Some(ha_types::TaskKind::Fast)
                } else {
                    call.arguments
                        .get("taskKind")
                        .and_then(|v| v.as_str())
                        .and_then(ha_types::TaskKind::parse_loose)
                        .or(snap.task_kind)
                };
                // Reviewer rejection loop circuit breaker: stop spinning after MAX_REVIEW_REJECT_ROUNDS.
                if caller_role == ha_types::ConsoleAgentRole::Implicit
                    && matches!(
                        parsed_subagent_role,
                        Some(ha_types::SubagentRole::Planner) | Some(ha_types::SubagentRole::Worker)
                    )
                {
                    let rejected_rounds = snap
                        .review_receipts
                        .iter()
                        .filter(|r| r.verdict == "rejected")
                        .count();
                    if rejected_rounds >= ha_types::MAX_REVIEW_REJECT_ROUNDS {
                        return Some(err(format!(
                            "审查打回次数熔断（已达 {} 轮上限）：禁止继续自动重规划或重写自旋。请立即停止并按分级上行链交由上一级处理（Implicit 满 2 轮 -> Explicit -> CEO；CEO 满 2 轮仍不行 -> 交人类裁决 ask.user），严禁把旁支问题塞进主线反复重跑全流程。",
                            ha_types::MAX_REVIEW_REJECT_ROUNDS
                        )));
                    }
                }
                // Hard Anti-Scope-Creep Subagent Budget Gate:
                // Physically prevents a single task tree from spiraling into dozens of recursive
                // Planner/Worker/Reviewer sub-tasks (especially on low-power routers/edge nodes).
                if let Some(sub_role) = parsed_subagent_role {
                    let (low_power, total_children, same_role_children) = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        let lp = st.power_mode.enabled;
                        let mut total = 0usize;
                        let mut same = 0usize;
                        for t in st.tasks.values() {
                            if !t.archived && t.parent_task_id.as_deref() == Some(task_id) && t.subagent_role.is_some() {
                                total += 1;
                                if t.subagent_role == Some(sub_role) {
                                    same += 1;
                                }
                            }
                        }
                        (lp, total, same)
                    };
                    let max_total = if low_power { 6 } else { 16 };
                    let max_same_role = if low_power { 2 } else { 4 };
                    if total_children >= max_total {
                        return Some(err(format!(
                            "范围膨胀熔断：当前任务树已派生 {total_children} 个子任务（上限 {max_total}，低功耗模式={low_power}），禁止继续拆分或重派新子任务。请立即基于已有产物与证据收口交付，或向上游回报真实边界。"
                        )));
                    }
                    if matches!(sub_role, ha_types::SubagentRole::Planner | ha_types::SubagentRole::Reviewer)
                        && same_role_children >= max_same_role
                    {
                        return Some(err(format!(
                            "范围膨胀熔断：当前任务树已派发 {same_role_children} 次 {:?}（上限 {max_same_role}），禁止无限循环重派。请直接汇总现有结论并收口，或上报显式 Agent/CEO 裁决。",
                            sub_role
                        )));
                    }
                }
                // Inject immutable Origin Anchor into Planner and Reviewer directives so both
                // planning and review strictly align with the original user request / root Ticket.
                if matches!(
                    parsed_subagent_role,
                    Some(ha_types::SubagentRole::Planner | ha_types::SubagentRole::Reviewer)
                ) && !effective_directive.contains("[原始需求锚点 · Origin Anchor")
                {
                    if let Some(anchor) = self.resolve_origin_anchor_for_task(task_id) {
                        let gate_note = if parsed_subagent_role == Some(ha_types::SubagentRole::Planner) {
                            "【Planner 原始需求对齐硬门禁】规划前必须逐条核对本子任务是否与上方「原始需求锚点」一致；若派发指令包含原始需求未要求的额外框架/看门狗/回退演练/删除算子等膨胀范围，必须主动裁剪回最小必要边界并在计划中标注 scopeDrift。"
                        } else {
                            "【Reviewer 原始需求对齐硬门禁】审查时必须以「原始需求锚点」为唯一验收基准：一方面拦截补丁式绕过，另一方面禁止借审查扩大原始需求范围、禁止为测试残留要求新建子项目或额外演练框架。"
                        };
                        effective_directive = format!(
                            "{anchor}\n{gate_note}\n\n---\n{effective_directive}"
                        );
                    }
                }
                // Planner -> Worker Contract Gate & Injection:
                // Complex Coding / Debug tasks MUST first obtain a completed `planner` contract,
                // while small tasks explicitly marked `taskKind="fast"` / `gateTier="fast"` by the
                // splitter bypass the 3-stage hard gate to finish the mainline fastest and cleanest.
                if parsed_subagent_role == Some(ha_types::SubagentRole::Worker) {
                    let skips_gate = parsed_task_kind
                        .map(|k| k.skips_plan_and_review_gate())
                        .unwrap_or(false);
                    let requires_planner = !skips_gate
                        && (parsed_task_kind
                            .map(|k| k.requires_plan_and_review())
                            .unwrap_or(false)
                            || !write_scope.is_empty());
                    let (planner_contract, planner_provider_exhausted) = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        let contract = st
                            .tasks
                            .values()
                            .filter(|t| {
                                !t.archived
                                    && t.parent_task_id.as_deref() == Some(task_id)
                                    && t.subagent_role == Some(ha_types::SubagentRole::Planner)
                                    && matches!(
                                        t.status,
                                        ha_types::TaskStatus::Succeeded
                                            | ha_types::TaskStatus::ReadyForReview
                                    )
                            })
                            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                            .and_then(|t| {
                                t.checkpoint
                                    .as_ref()
                                    .map(|c| c.summary.trim().to_string())
                                    .filter(|s| !s.is_empty())
                                    .map(|s| (t.task_id.clone(), t.title.clone(), s))
                            });
                        let exhausted = st.tasks.values().any(|t| {
                            !t.archived
                                && t.parent_task_id.as_deref() == Some(task_id)
                                && t.subagent_role == Some(ha_types::SubagentRole::Planner)
                                && t.status == ha_types::TaskStatus::Failed
                                && t.error.is_some()
                        });
                        (contract, exhausted)
                    };
                    if requires_planner
                        && planner_contract.is_none()
                        && !planner_provider_exhausted
                        && ha_types::ConsoleAgentRole::from_agent_key(holder)
                            == ha_types::ConsoleAgentRole::Implicit
                    {
                        return Some(err(
                            "Planner 合同门禁拒绝：当前任务属于 coding / debug（或声明了非空 writeScope），隐式 Agent 禁止绕过 Planner 自己写方案直接派发 Worker。请先调用 task.create(subagentRole=\"planner\", writeScope=[], ...) 产出调查与执行合同，拿到 Planner 回执后再派发 Worker。"
                                .to_string(),
                        ));
                    }
                    if let Some((pid_task, ptitle, psummary)) = planner_contract {
                        if !effective_directive.contains("[Planner 调查报告与执行合同]") {
                            effective_directive = format!(
                                "[Planner 调查报告与执行合同 · {pid_task} ({ptitle})]\n{psummary}\n\n---\n{effective_directive}"
                            );
                        }
                    }
                }
                // Framework-Forced Provider Binding: when a subagent role has a configured provider
                // in `subagent_defaults`, ignore ad-hoc model-supplied `providerId` so routing is
                // 100% governed by framework config.
                let role_has_configured_provider = parsed_subagent_role.map(|r| {
                    let rk = match r {
                        ha_types::SubagentRole::Planner => "planner",
                        ha_types::SubagentRole::Reviewer => "reviewer",
                        ha_types::SubagentRole::Worker => "worker",
                    };
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.subagent_defaults
                        .get(rk)
                        .and_then(|c| c.provider.as_deref())
                        .map(str::trim)
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
                }).unwrap_or(false);
                let effective_provider_id = if role_has_configured_provider {
                    None
                } else {
                    call.arguments
                        .get("providerId")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                };
                let bug_ids: Vec<String> = call
                    .arguments
                    .get("bugIds")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                for bid in &bug_ids {
                    if self.get_bug(bid).is_none() {
                        return Some(err(format!(
                            "未知的 Bug/Feature ID：{bid}。请先调用 bug.search 核查或 bug.create 建单后再传入 bugIds。"
                        )));
                    }
                }
                if !bug_ids.is_empty() {
                    let bug_ctx = self.format_bugs_context_for_ticket(&bug_ids);
                    if !bug_ctx.is_empty() {
                        effective_directive = format!("{effective_directive}{bug_ctx}");
                    }
                }
                let delivery_mode = call
                    .arguments
                    .get("deliveryMode")
                    .or_else(|| call.arguments.get("delivery_mode"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_else(|| "parallel".to_string());
                let steer_target_tid = call
                    .arguments
                    .get("targetTaskId")
                    .or_else(|| call.arguments.get("target_task_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let after_task_id = call
                    .arguments
                    .get("afterTaskId")
                    .or_else(|| call.arguments.get("after_task_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if delivery_mode == "steer" {
                    let resolved_target = steer_target_tid.map(ToString::to_string).or_else(|| {
                        to_agent.as_deref().and_then(|ak| {
                            self.list_tasks_for_agent(Some(ak))
                                .into_iter()
                                .find(|t| matches!(t.snapshot.status, ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting))
                                .map(|t| t.snapshot.task_id)
                        })
                    });
                    if let Some(target_tid) = resolved_target {
                        return match self.steer_task(&target_tid, &effective_directive, Vec::new()).await {
                            Ok(steered) => Some(ok(json!({
                                "steered": true,
                                "deliveryMode": "steer",
                                "taskId": target_tid,
                                "task": steered,
                            })
                            .to_string())),
                            Err(e) => Some(err(e.to_string())),
                        };
                    }
                }
                let mut depends_on = depends_on;
                if delivery_mode == "queue" {
                    let queue_after = after_task_id.map(ToString::to_string).or_else(|| {
                        to_agent.as_deref().and_then(|ak| {
                            self.list_tasks_for_agent(Some(ak))
                                .into_iter()
                                .find(|t| {
                                    t.snapshot.task_id != task_id
                                        && matches!(
                                            t.snapshot.status,
                                            ha_types::TaskStatus::Running | ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created
                                        )
                                })
                                .map(|t| t.snapshot.task_id)
                        })
                    });
                    if let Some(prev_tid) = queue_after {
                        if !depends_on.iter().any(|d| d == &prev_tid) {
                            depends_on.push(prev_tid);
                        }
                    }
                }
                let minted_ticket_id = self
                    .mint_dispatch_ticket_with_bugs(
                        dispatch_proj,
                        snap.ticket_id.as_deref(),
                        &title,
                        &effective_directive,
                        &creator_key,
                        Some(task_id),
                        assignee_str,
                        None,
                        &bug_ids,
                    )
                    .ok()
                    .map(|t| t.ticket_id);
                match self.create_task(
                    TaskCreateInput {
                        title,
                        directive: effective_directive,
                        project_id: target_proj_id,
                        parent_task_id: Some(task_id.to_string()),
                        ticket_id: minted_ticket_id.clone(),
                        creator_id: Some(creator_key),
                        initial_owner: to_agent.clone(),
                        agent_key: to_agent,
                        workspace_cwd: target_cwd,
                        subagent_role: parsed_subagent_role,
                        task_kind: parsed_task_kind,
                        provider_id: effective_provider_id,
                        depends_on,
                        write_scope,
                        ..Default::default()
                    },
                    true,
                ) {
                    Ok(c) => {
                        self.record_dispatch_event(
                            &c.snapshot.task_id,
                            Some(task_id),
                            minted_ticket_id.as_deref(),
                            holder,
                            c.snapshot.agent_key.as_deref(),
                            c.snapshot.subagent_role,
                            c.snapshot.task_kind,
                            "task.create",
                            "queued",
                            None,
                            Some(&c.snapshot.title),
                        );
                        if let Some(ref tid_str) = minted_ticket_id {
                            let _ = self.update_structured_ticket(
                                tid_str,
                                holder,
                                Some(ha_types::TicketStatus::InProgress),
                                Some(&c.snapshot.task_id),
                                None,
                            );
                        }
                        let mut out_val = json!(c);
                        if matches!(
                            ha_types::ConsoleAgentRole::from_agent_key(holder),
                            ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                        ) {
                            if let Some(obj) = out_val.as_object_mut() {
                                obj.insert(
                                    "nextActionHint".into(),
                                    serde_json::Value::String(
                                        "任务已异步派发，下游完成后框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以承接其他项目，无需原地 sleep 轮询等待。".into(),
                                    ),
                                );
                            }
                        }
                        Some(ok(out_val.to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.handoff" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let to = call
                    .arguments
                    .get("toOwner")
                    .and_then(|v| v.as_str())
                    .unwrap_or(DEFAULT_CEO_AGENT_KEY);
                let stage: TaskStage = call
                    .arguments
                    .get("stage")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(TaskStage::ReadyForReview);
                let reason = call.arguments.get("reason").and_then(|v| v.as_str());
                let manager_advisory = self.detect_unproductive_handoff_advisory(tid, holder, to);
                let epoch = self.get_task(tid).map(|t| t.snapshot.owner_epoch).unwrap_or(1);
                match task_handoff_op(&self.store, tid, holder, to, epoch, stage, reason, None) {
                    Ok(s) => {
                        self.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(tid.to_string(), s.clone());
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": tid, "handedTo": to, "stage": stage }),
                        );
                        if let Some(ref adv) = manager_advisory {
                            let mgr = self.resolve_origin_initiator(&s);
                            let _ = self.send_agent_comm(
                                "framework-manager-advisory",
                                &mgr,
                                &format!("无进展往返提醒（{}）", s.title),
                                adv,
                            );
                        }
                        if matches!(stage, TaskStage::Executing | TaskStage::Dispatching) {
                            let is_currently_active = {
                                let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                                if st.active.contains(tid) {
                                    st.pending_requeue.insert(tid.to_string());
                                    true
                                } else {
                                    false
                                }
                            };
                            if !is_currently_active {
                                let _ = self.enqueue(tid);
                            }
                        } else if stage == TaskStage::ReadyForReview {
                            let _ = self.inspect_task_anomalies();
                        }
                        if let Some(adv) = manager_advisory {
                            Some(ok(json!({ "task": s, "managerAdvisory": adv }).to_string()))
                        } else {
                            Some(ok(json!(s).to_string()))
                        }
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.resume" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let new_dir = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let Some(existing) = self.get_task(tid) else {
                    return Some(err(format!("unknown task: {tid}")));
                };
                if let Some(d) = new_dir {
                    let mut upd = std::collections::BTreeMap::new();
                    upd.insert("directive".into(), serde_json::Value::String(d.to_string()));
                    upd.insert("stage".into(), serde_json::Value::String("executing".into()));
                    if let Err(e) = self.store.append(&self.store.journal_path(tid), "task.updated", upd) {
                        return Some(err(format!("task.resume 更新指令失败：{e}")));
                    }
                    if let Some(r) = self.store.rebuild_task_snapshot(tid) {
                        self.state
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .tasks
                            .insert(tid.to_string(), r);
                    }
                }
                match self.enqueue(tid) {
                    Ok(()) => Some(ok(json!({ "resumed": true, "taskId": tid, "previousStatus": existing.snapshot.status }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "task.update" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let Some(existing_task) = self.get_task(tid) else {
                    return Some(err(format!("unknown task: {tid}")));
                };
                let new_directive_raw = call
                    .arguments
                    .get("directive")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let aligned_directive_owned = new_directive_raw.map(|d| {
                    if d.contains("[原始需求锚点 · Origin Anchor") {
                        d.to_string()
                    } else if let Some(anchor) = self.resolve_origin_anchor_for_task(tid) {
                        format!(
                            "{anchor}\n【目标更新对齐校验】本次目标更新必须严格对齐上方「原始需求锚点」，不得偏离或擅自膨胀原始用户需求/Ticket 边界。\n\n---\n{d}"
                        )
                    } else {
                        d.to_string()
                    }
                });
                let new_directive = aligned_directive_owned.as_deref();
                let update_mode = call
                    .arguments
                    .get("deliveryMode")
                    .or_else(|| call.arguments.get("delivery_mode"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let is_currently_running = matches!(
                    existing_task.snapshot.status,
                    ha_types::TaskStatus::Running | ha_types::TaskStatus::Waiting
                );
                // If target is Running and caller provides a new directive:
                // - deliveryMode="queue": append a follow-up queued task behind `tid` without interrupting;
                // - deliveryMode="steer" (or default): actually preempt & steer `tid` immediately!
                if is_currently_running && tid != task_id {
                    if let Some(dir_text) = new_directive {
                        if update_mode.as_deref() == Some("queue") {
                            let follow_title = call
                                .arguments
                                .get("title")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                                .unwrap_or_else(|| format!("后续排队：{}", dir_text.chars().take(48).collect::<String>()));
                            match self.create_task(
                                TaskCreateInput {
                                    title: follow_title,
                                    directive: dir_text.to_string(),
                                    project_id: existing_task.snapshot.project_id.clone(),
                                    parent_task_id: existing_task.snapshot.parent_task_id.clone(),
                                    ticket_id: existing_task.snapshot.ticket_id.clone(),
                                    creator_id: Some(holder.to_string()),
                                    initial_owner: existing_task.snapshot.agent_key.clone(),
                                    agent_key: existing_task.snapshot.agent_key.clone(),
                                    workspace_cwd: existing_task.snapshot.workspace_cwd.clone(),
                                    subagent_role: existing_task.snapshot.subagent_role,
                                    task_kind: existing_task.snapshot.task_kind,
                                    depends_on: vec![tid.to_string()],
                                    write_scope: existing_task.snapshot.write_scope.clone(),
                                    ..Default::default()
                                },
                                true,
                            ) {
                                Ok(created) => {
                                    return Some(ok(json!({
                                        "updated": true,
                                        "deliveryMode": "queue",
                                        "queuedAfterTaskId": tid,
                                        "taskId": created.snapshot.task_id,
                                        "editableInQueue": true,
                                    })
                                    .to_string()));
                                }
                                Err(e) => return Some(err(e.to_string())),
                            }
                        } else {
                            return match self.steer_task(tid, dir_text, Vec::new()).await {
                                Ok(steered) => Some(ok(json!({
                                    "updated": true,
                                    "steered": true,
                                    "deliveryMode": "steer",
                                    "taskId": tid,
                                    "task": steered,
                                })
                                .to_string())),
                                Err(e) => Some(err(e.to_string())),
                            };
                        }
                    }
                }
                let edited_in_queue = matches!(
                    existing_task.snapshot.status,
                    ha_types::TaskStatus::Queued | ha_types::TaskStatus::Created
                );
                let mut upd = std::collections::BTreeMap::new();
                if let Some(t) = call.arguments.get("title").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                    upd.insert("title".into(), serde_json::Value::String(t.to_string()));
                }
                if let Some(n) = call.arguments.get("progressNote").and_then(|v| v.as_str()) {
                    upd.insert("progressNote".into(), serde_json::Value::String(n.to_string()));
                }
                if let Some(d) = new_directive {
                    upd.insert("directive".into(), serde_json::Value::String(d.to_string()));
                }
                if let Some(s) = call.arguments.get("stage").and_then(|v| v.as_str()) {
                    if s != "closed" {
                        upd.insert("stage".into(), serde_json::Value::String(s.to_string()));
                    }
                }
                if let Err(e) = self.store.append(&self.store.journal_path(tid), "task.updated", upd) {
                    return Some(err(e.to_string()));
                }
                if let Some(r) = self.store.rebuild_task_snapshot(tid) {
                    self.state
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .tasks
                        .insert(tid.to_string(), r);
                }
                self.broadcast_update("task.updated", json!({ "taskId": tid }));
                Some(ok(json!({
                    "updated": true,
                    "editedInQueue": edited_in_queue,
                    "taskId": tid
                })
                .to_string()))
            }
            "task.close" => {
                let tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let outcome = call
                    .arguments
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded");
                let raw_summary = call
                    .arguments
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_summary.is_empty() {
                    return Some(err(
                        "没有 summary 不可以停止/关闭任务：调用 task.close 必须提供非空 summary（说明目标、过程与结果），以写入最终 checkpoint 并推进显式会话总结。"
                            .to_string(),
                    ));
                }
                let summary = Some(raw_summary);
                // Guard against premature parent closure while child tasks (e.g., independent review)
                // or outgoing cross-project tickets are still live/in-flight.
                let mut verified_review_receipt_id: Option<String> = None;
                if outcome == "succeeded" {
                    let live_kids = self.live_child_ids(tid);
                    let live_tickets = self.live_outgoing_ticket_ids(tid);
                    if !live_kids.is_empty() || !live_tickets.is_empty() {
                        let mut parts = Vec::new();
                        if !live_kids.is_empty() {
                            parts.push(format!(
                                "{} 个在途子任务（{}）",
                                live_kids.len(),
                                live_kids.join(", ")
                            ));
                        }
                        if !live_tickets.is_empty() {
                            parts.push(format!(
                                "{} 个未结案跨项目 Ticket（{}）",
                                live_tickets.len(),
                                live_tickets.join(", ")
                            ));
                        }
                        return Some(err(format!(
                            "拒绝过早关闭任务 {tid}：仍有 {} 尚未完成或收口。严禁在子任务（含独立 review）或跨项目 Ticket 尚在途时将父任务标为 succeeded 关闭；请等待所有回执返回后再验收关闭，或先显式停止/退回不再需要的在途项。",
                            parts.join("、")
                        )));
                    }
                    match self.check_review_receipt_gate(tid) {
                        Ok(Some(rec)) => {
                            verified_review_receipt_id = Some(rec.receipt_id);
                        }
                        Ok(None) => {}
                        Err(msg) => return Some(err(msg)),
                    }
                }
                self.record_dispatch_event(
                    tid,
                    None,
                    None,
                    holder,
                    None,
                    None,
                    None,
                    "task.close",
                    outcome,
                    verified_review_receipt_id.as_deref(),
                    Some(raw_summary),
                );
                // Live-Turn Checkpoint + Summary Law: ALWAYS commit a 3-layer final checkpoint on
                // `tid` (whether closing self or closing a delegated task) and advance the
                // Explicit/CEO session conversation with the non-empty summary.
                let fc = if tid == task_id { turn_file_changes } else { &[] };
                self.ensure_terminal_checkpoint_and_summary(
                    tid,
                    outcome,
                    Some(raw_summary),
                    "完成本轮收口校验并执行 task.close 交付关闭",
                    fc,
                );
                if tid == task_id
                    && matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(holder),
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    )
                {
                    self.append_task_conclusion_chat(raw_summary, holder, task_id);
                }
                let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                let has_manager_authority = match caller_role {
                    ha_types::ConsoleAgentRole::Ceo => true,
                    ha_types::ConsoleAgentRole::Explicit => {
                        let holder_proj = ha_types::project_id_from_agent_key(holder);
                        !holder_proj.is_empty()
                            && self
                                .get_task(tid)
                                .map(|t| self.task_belongs_to_project(&t.snapshot, holder_proj))
                                .unwrap_or(false)
                    }
                    _ => false,
                };
                let close_roles: &[ha_types::TaskAuthorityRole] = if has_manager_authority {
                    &[ha_types::TaskAuthorityRole::Admin]
                } else {
                    &[]
                };
                self.reconcile_plan_steps_on_terminal(tid, outcome);
                match task_close_op(&self.store, tid, holder, close_roles, outcome, summary) {
                    Ok(s) => {
                        let abort_tx = {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            st.tasks.insert(tid.to_string(), s.clone());
                            st.queue.retain(|id| id != tid);
                            if tid != task_id {
                                st.active.remove(tid);
                                st.abort_txs.remove(tid)
                            } else {
                                None
                            }
                        };
                        if let Some(tx) = abort_tx {
                            let _ = tx.send(true);
                        }
                        // If the closed top-level task was bound to a Ticket, resolve/reject the
                        // Ticket cleanly so linked Bugs and originator callbacks never stall.
                        if s.subagent_role.is_none() {
                            if let Some(ref bound_tkt) = s.ticket_id {
                                let is_rej = matches!(outcome, "failed" | "stopped");
                                let _ = self.resolve_or_reject_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    raw_summary,
                                );
                            }
                        }
                        self.cascade_close_reviewed_children(tid, outcome);
                        let _ = self.activate_memory_agent_for_closed_task(&s, outcome);
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": tid, "closed": true, "outcome": outcome }),
                        );
                        self.notify_dag_reevaluation(tid, "task_closed");
                        let _ = self.inspect_task_anomalies();
                        self.drain_queue();
                        Some(ok(json!(s).to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "permission.request" => {
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("需要权限审批");
                match self.escalate_task_blocked(
                    task_id,
                    ha_types::ApprovalKind::Permission,
                    reason,
                    holder,
                ) {
                    Ok(t) => Some(ok(json!({ "escalated": true, "task": t }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "approval.approve" | "approval.reject" | "approval.escalate" => {
                let target_tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let note = call.arguments.get("note").and_then(|v| v.as_str());
                let decision = match call.name.as_str() {
                    "approval.approve" => "approve",
                    "approval.reject" => "reject",
                    _ => "escalate",
                };
                match self
                    .resolve_task_approval(target_tid, decision, holder, note)
                    .await
                {
                    Ok(t) => Some(ok(json!({ "ok": true, "decision": decision, "task": t }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "memory.commit_default" => {
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref())
                    .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&snap.title);
                let content = call
                    .arguments
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                self.record_checkpoint_to_stream_memory(pid, task_id, &format!("mem-stream-{task_id}"), title, content);
                Some(ok(json!({ "committed": true, "projectId": pid, "layer": "stream" }).to_string()))
            }
            "memory.propose_approval" => {
                let scope_str = call
                    .arguments
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .unwrap_or("project_memory");
                let scope = match scope_str {
                    "user_preference" => ha_types::MemoryTargetScope::UserPreference,
                    "global_memory" => ha_types::MemoryTargetScope::GlobalMemory,
                    _ => ha_types::MemoryTargetScope::ProjectMemory,
                };
                let pid = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("语义与记忆待审提案");
                let content = call
                    .arguments
                    .get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let conflict = call.arguments.get("conflict").and_then(|v| v.as_str());
                let full_content = if let Some(c) = conflict {
                    format!("{content}\n[冲突说明] {c}")
                } else {
                    content.to_string()
                };
                let entry = self.propose_memory_for_approval(scope, pid, Some(task_id), title, &full_content);
                Some(ok(json!({ "proposed": true, "entry": entry }).to_string()))
            }
            "ticket.create" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref())
                    .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID);
                let kind = call
                    .arguments
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("bug");
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("未命名 Ticket");
                let desc = call
                    .arguments
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let assignee = call
                    .arguments
                    .get("assigneeAgentKey")
                    .and_then(|v| v.as_str());
                let bug_ids: Vec<String> = call
                    .arguments
                    .get("bugIds")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                for bid in &bug_ids {
                    if self.get_bug(bid).is_none() {
                        return Some(err(format!(
                            "未知的 Bug/Feature ID：{bid}。请先调用 bug.search 核查或 bug.create 建单后再传入 bugIds。"
                        )));
                    }
                }
                let effective_desc = desc.to_string();
                let caller_proj_for_tkt = ha_types::project_id_from_agent_key(holder);
                let is_cross_proj_tkt = !target_proj.is_empty()
                    && ha_types::canonical_project_id(target_proj) != caller_proj_for_tkt;
                let parent_tkt_for_remote = if is_cross_proj_tkt
                    && ha_types::ConsoleAgentRole::from_agent_key(holder)
                        != ha_types::ConsoleAgentRole::Ceo
                {
                    None
                } else {
                    snap.ticket_id.as_deref()
                };
                if let Some((remote_dev_id, remote_dev_name)) = self.remote_machine_for_project(target_proj) {
                    let bug_ctx = self.format_bugs_context_for_ticket(&bug_ids);
                    let local_origin_tkt = self
                        .mint_dispatch_ticket_with_bugs(
                            target_proj,
                            parent_tkt_for_remote,
                            title,
                            &effective_desc,
                            holder,
                            Some(task_id),
                            assignee.unwrap_or(&format!("remote:{remote_dev_id}")),
                            None,
                            &bug_ids,
                        )
                        .ok()
                        .map(|t| t.ticket_id);
                    let (ws_id, ws_name, ws_cwd, proj_name) = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.workspaces
                            .workspaces
                            .iter()
                            .find_map(|w| {
                                w.projects.iter().find(|p| p.id == target_proj).map(|p| {
                                    (
                                        Some(w.id.clone()),
                                        Some(w.name.clone()),
                                        Some(w.cwd.clone()),
                                        Some(p.name.clone()),
                                    )
                                })
                            })
                            .unwrap_or((None, None, None, None))
                    };
                    let payload = json!({
                        "projectId": target_proj,
                        "workspaceId": ws_id,
                        "workspaceName": ws_name,
                        "workspaceCwd": ws_cwd,
                        "projectName": proj_name,
                        "kind": kind,
                        "title": title,
                        "description": effective_desc,
                        "bugIds": bug_ids,
                        "bugContext": bug_ctx,
                        "assigneeAgentKey": assignee,
                        "fromAgentKey": holder,
                        "fromTaskId": task_id,
                        "originTicketId": local_origin_tkt,
                    });
                    return match self
                        .send_remote_envelope(&remote_dev_id, "ticket.create", payload, "durable_queue")
                        .await
                    {
                        Ok(res) => Some(ok(json!({
                            "created": res.ok,
                            "remote": true,
                            "originTicketId": local_origin_tkt,
                            "targetMachineId": remote_dev_id,
                            "targetMachineName": remote_dev_name,
                            "delivery": res,
                            "nextActionHint": "跨机器 Ticket 已派发，目标节点完成回传后框架会自动唤醒你。如当前无其他立即可处理事项，建议调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地轮询等待。",
                        })
                        .to_string())),
                        Err(e) => Some(err(format!(
                            "跨机器 Ticket 投递到 {remote_dev_id} 失败：{e}"
                        ))),
                    };
                }
                match self.create_structured_ticket_with_bugs(
                    target_proj,
                    kind,
                    title,
                    &effective_desc,
                    assignee,
                    holder,
                    Some(task_id),
                    &bug_ids,
                ) {
                    Ok(rec) => Some(ok(json!({
                        "created": true,
                        "ticket": rec,
                        "nextActionHint": "Ticket 已派发给目标项目，下游回传 summary 或需裁决时框架会自动唤醒你。如当前无其他立即可处理事项，建议直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 进入 IDLE 状态以随时承接新项目，无需原地 sleep 轮询等待。"
                    }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "bug.search" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or(snap.project_id.as_deref());
                let query = call
                    .arguments
                    .get("query")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let kind = call
                    .arguments
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .map(ha_types::BugKind::parse_loose);
                let include_closed = call
                    .arguments
                    .get("includeClosed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let bugs = self.search_bugs(target_proj, query, kind, include_closed);
                Some(ok(json!({
                    "projectId": target_proj,
                    "query": query,
                    "includeClosed": include_closed,
                    "count": bugs.len(),
                    "bugs": bugs,
                })
                .to_string()))
            }
            "bug.create" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or(snap.project_id.as_deref());
                let kind_raw = call
                    .arguments
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("bug");
                let kind = ha_types::BugKind::parse_loose(kind_raw);
                let title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let description = call
                    .arguments
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let raw_severity = call.arguments.get("severity").and_then(|v| v.as_str());
                let norm_severity = ha_types::normalize_bug_severity(raw_severity);
                let is_blocking_bug = ha_types::is_blocking_bug_severity(Some(&norm_severity));
                let source = call.arguments.get("source").and_then(|v| v.as_str());
                let tags: Vec<String> = call
                    .arguments
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let evidence: Vec<String> = call
                    .arguments
                    .get("evidence")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                match self.create_bug(
                    target_proj,
                    kind,
                    title,
                    description,
                    Some(&norm_severity),
                    source,
                    tags,
                    evidence,
                    holder,
                ) {
                    Ok(rec) => {
                        let hint = if is_blocking_bug {
                            "该 Bug 为 P0/P1 阻断级，已入账。仅当其直接阻断当前主线交付时才处理或上报裁决。"
                        } else {
                            "该 Bug 为非 P0/P1（不阻断主线），已入账留痕；请立即继续当前主线任务，严禁为该旁支 Bug 中断主线或另开修复子任务。"
                        };
                        Some(ok(json!({
                            "created": true,
                            "severity": norm_severity,
                            "blocking": is_blocking_bug,
                            "bug": rec,
                            "nextActionHint": hint,
                        })
                        .to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "bug.reopen" => {
                let bug_id = call
                    .arguments
                    .get("bugId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let reason = call
                    .arguments
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let evidence = call.arguments.get("evidence").and_then(|v| v.as_str());
                let source = call.arguments.get("source").and_then(|v| v.as_str());
                match self.reopen_bug(bug_id, reason, evidence, source, holder) {
                    Ok(rec) => Some(ok(json!({ "reopened": true, "bug": rec }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "bug.update" => {
                let bug_id = call
                    .arguments
                    .get("bugId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let status = call
                    .arguments
                    .get("status")
                    .and_then(|v| v.as_str())
                    .and_then(ha_types::BugStatus::parse_loose);
                let note = call.arguments.get("note").and_then(|v| v.as_str());
                let evidence = call.arguments.get("evidence").and_then(|v| v.as_str());
                let resolution = call.arguments.get("resolution").and_then(|v| v.as_str());
                let linked_ticket = call
                    .arguments
                    .get("linkedTicketId")
                    .and_then(|v| v.as_str());
                match self.update_bug(
                    bug_id,
                    status,
                    note,
                    evidence,
                    resolution,
                    linked_ticket,
                    holder,
                ) {
                    Ok(rec) => Some(ok(json!({ "updated": true, "bug": rec }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ticket.list" => {
                let target_proj = call
                    .arguments
                    .get("projectId")
                    .and_then(|v| v.as_str())
                    .or(snap.project_id.as_deref());
                let structured = self.list_structured_tickets(target_proj);
                let legacy = target_proj
                    .map(|p| self.list_project_tickets(p))
                    .unwrap_or_default();
                Some(ok(
                    json!({ "projectId": target_proj, "tickets": structured, "boardTickets": legacy })
                        .to_string(),
                ))
            }
            "ticket.update" => {
                let tid = call
                    .arguments
                    .get("ticketId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let status = call
                    .arguments
                    .get("status")
                    .and_then(|v| serde_json::from_value::<ha_types::TicketStatus>(v.clone()).ok());
                let linked = call.arguments.get("linkedTaskId").and_then(|v| v.as_str());
                let note = call.arguments.get("note").and_then(|v| v.as_str());
                match self.update_structured_ticket(tid, holder, status, linked, note) {
                    Ok(rec) => Some(ok(json!({ "updated": true, "ticket": rec }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ticket.resolve" | "ticket.reject" => {
                let rejected = call.name == "ticket.reject";
                let tid = call
                    .arguments
                    .get("ticketId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let res_text = call
                    .arguments
                    .get("summary")
                    .or_else(|| {
                        call.arguments
                            .get(if rejected { "reason" } else { "resolution" })
                    })
                    .or_else(|| call.arguments.get("resolution"))
                    .or_else(|| call.arguments.get("reason"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if res_text.is_empty() {
                    return Some(err(
                        "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。"
                            .to_string(),
                    ));
                }
                let mut ticket_review_receipt_id: Option<String> = None;
                if !rejected {
                    let linked_tid = self
                        .list_structured_tickets(None)
                        .into_iter()
                        .find(|t| t.ticket_id == tid)
                        .and_then(|t| t.linked_task_id);
                    let check_tid = linked_tid.as_deref().unwrap_or(task_id);
                    match self.check_review_receipt_gate(check_tid) {
                        Ok(Some(rec)) => {
                            ticket_review_receipt_id = Some(rec.receipt_id);
                        }
                        Ok(None) => {}
                        Err(msg) => return Some(err(msg)),
                    }
                }
                match self.resolve_or_reject_ticket(tid, holder, rejected, res_text) {
                    Ok(rec) => {
                        self.record_dispatch_event(
                            rec.linked_task_id.as_deref().unwrap_or(task_id),
                            None,
                            Some(&rec.ticket_id),
                            holder,
                            Some(&rec.from_agent_key),
                            None,
                            None,
                            if rejected { "ticket.reject" } else { "ticket.resolve" },
                            if rejected { "rejected" } else { "resolved" },
                            ticket_review_receipt_id.as_deref(),
                            Some(res_text),
                        );
                        Some(ok(json!({
                            "ok": true,
                            "ticket": rec,
                            "reviewReceiptId": ticket_review_receipt_id,
                        })
                        .to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "comm.inbox" => {
                let include_read = call
                    .arguments
                    .get("includeRead")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let msgs = self.read_agent_inbox_unread(holder, include_read);
                Some(ok(json!({ "agentKey": holder, "count": msgs.len(), "messages": msgs }).to_string()))
            }
            "comm.send" => {
                let to = call
                    .arguments
                    .get("toAgentKey")
                    .or_else(|| call.arguments.get("toAddress"))
                    .or_else(|| call.arguments.get("to"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(DEFAULT_CEO_AGENT_KEY);
                // Support canonical `machine.workspace` / `nickname.workspace` / `machine.ceo` addressing
                if let Some((remote_dev_id, remote_nick, resolved_target_key)) =
                    self.resolve_machine_workspace_address(to)
                {
                    let subject = call
                        .arguments
                        .get("subject")
                        .and_then(|v| v.as_str())
                        .unwrap_or("跨机器消息");
                    let body = call
                        .arguments
                        .get("body")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let payload = json!({
                        "fromAgentKey": holder,
                        "toAgentKey": resolved_target_key,
                        "subject": subject,
                        "body": body,
                    });
                    return match self
                        .send_remote_envelope(&remote_dev_id, "comm.send", payload, "durable_queue")
                        .await
                    {
                        Ok(res) => Some(ok(json!({
                            "sent": res.ok,
                            "remote": true,
                            "targetMachineId": remote_dev_id,
                            "targetMachineName": remote_nick,
                            "resolvedTargetKey": resolved_target_key,
                            "delivery": res,
                        })
                        .to_string())),
                        Err(e) => Some(err(format!(
                            "跨机器消息投递到 {remote_dev_id} 失败：{e}"
                        ))),
                    };
                }
                let caller_proj = ha_types::project_id_from_agent_key(holder);
                let target_proj_str = ha_types::project_id_from_agent_key(to);
                let is_cross_proj = !target_proj_str.is_empty() && target_proj_str != caller_proj;
                if is_cross_proj {
                    if !self.project_exists(target_proj_str) {
                        return Some(err(format!(
                            "目标项目不存在：{target_proj_str}，拒绝发送跨项目消息"
                        )));
                    }
                    if ha_types::ConsoleAgentRole::from_agent_key(to)
                        == ha_types::ConsoleAgentRole::Implicit
                    {
                        let explicit_key = ha_types::agent_key_for_project(
                            target_proj_str,
                            ha_types::ConsoleAgentRole::Explicit,
                        );
                        return Some(err(format!(
                            "跨项目封装红线：外部禁止直接向其他项目的隐式 Agent（{to}）发消息，请发送给目标项目的显式 Agent（{explicit_key}）。"
                        )));
                    }
                }
                if let Some((remote_dev_id, remote_dev_name)) = self.remote_machine_for_project(target_proj_str) {
                    let subject = call
                        .arguments
                        .get("subject")
                        .and_then(|v| v.as_str())
                        .unwrap_or("跨机器协作消息");
                    let body = call
                        .arguments
                        .get("body")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let payload = json!({
                        "toAgentKey": to,
                        "fromAgentKey": holder,
                        "subject": subject,
                        "body": body,
                    });
                    return match self
                        .send_remote_envelope(&remote_dev_id, "comm.send", payload, "durable_queue")
                        .await
                    {
                        Ok(res) => Some(ok(json!({
                            "sent": res.ok,
                            "remote": true,
                            "targetMachineId": remote_dev_id,
                            "targetMachineName": remote_dev_name,
                            "delivery": res,
                        })
                        .to_string())),
                        Err(e) => Some(err(format!(
                            "跨机器消息投递到 {remote_dev_id} 失败：{e}"
                        ))),
                    };
                }
                let subject = call
                    .arguments
                    .get("subject")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Agent 通知");
                let body = call
                    .arguments
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let wake = call
                    .arguments
                    .get("wake")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let auto_fix = call
                    .arguments
                    .get("autoFix")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Err(e) = self.send_agent_comm(holder, to, subject, body) {
                    return Some(err(e.to_string()));
                }
                self.append_chat(
                    "system",
                    &format!("[来自 {holder} · {subject}] {body}"),
                    Some(to),
                    Some(task_id),
                    &[],
                );
                let mut dispatched_task_id = None;
                if auto_fix || wake {
                    let target_proj = if !target_proj_str.is_empty() {
                        Some(target_proj_str.to_string())
                    } else {
                        snap.project_id.clone()
                    };
                    let target_cwd = target_proj
                        .as_deref()
                        .and_then(|pid| self.find_project_cwd(pid));
                    let eff_owner = if is_cross_proj {
                        ha_types::agent_key_for_project(
                            target_proj_str,
                            ha_types::ConsoleAgentRole::Explicit,
                        )
                    } else if matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(to),
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    ) && auto_fix
                    {
                        ha_types::sibling_agent_key(to, ha_types::ConsoleAgentRole::Implicit)
                    } else {
                        to.to_string()
                    };
                    let title = if auto_fix {
                        format!("自动修复：{subject}")
                    } else {
                        format!("收到消息唤醒：{subject}")
                    };
                    let directive = if auto_fix {
                        format!("收到来自 {holder} 的自动修复请求，请核查并处理：\n{body}")
                    } else {
                        format!("[来自 {holder} · {subject}]\n{body}")
                    };
                    // Single-Runtime Explicit/CEO Coalescing: if the target is CEO or Explicit and
                    // already has a live (Running/Queued/Created) runtime task, deliver via task.input
                    // to that single runtime instead of spawning extra Explicit runtimes.
                    let target_role = ha_types::ConsoleAgentRole::from_agent_key(&eff_owner);
                    let existing_single_rt = if matches!(
                        target_role,
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    ) {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.tasks
                            .values()
                            .find(|t| {
                                !t.archived
                                    && t.stage != Some(TaskStage::Closed)
                                    && matches!(
                                        t.status,
                                        ha_types::TaskStatus::Running
                                            | ha_types::TaskStatus::Queued
                                            | ha_types::TaskStatus::Created
                                    )
                                    && (t.current_owner.as_deref() == Some(eff_owner.as_str())
                                        || t.agent_key.as_deref() == Some(eff_owner.as_str()))
                            })
                            .map(|t| t.task_id.clone())
                    } else {
                        None
                    };
                    if let Some(existing_tid) = existing_single_rt {
                        let mut inp = std::collections::BTreeMap::new();
                        inp.insert("text".into(), serde_json::Value::String(directive));
                        let _ = self
                            .store
                            .append(&self.store.journal_path(&existing_tid), "task.input", inp);
                        dispatched_task_id = Some(existing_tid);
                    } else {
                        match self.create_task(
                            TaskCreateInput {
                                title,
                                directive,
                                project_id: target_proj,
                                parent_task_id: Some(task_id.to_string()),
                                creator_id: Some(holder.to_string()),
                                initial_owner: Some(eff_owner.clone()),
                                agent_key: Some(eff_owner),
                                workspace_cwd: target_cwd,
                                ..Default::default()
                            },
                            true,
                        ) {
                            Ok(t) => dispatched_task_id = Some(t.snapshot.task_id),
                            Err(e) => return Some(err(format!("消息已投递，但唤醒/派发失败：{e}"))),
                        }
                    }
                }
                Some(ok(json!({ "sent": true, "to": to, "wokenTaskId": dispatched_task_id, "autoFixTaskId": dispatched_task_id }).to_string()))
            }
            "plan.update" => {
                let target_tid = call
                    .arguments
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(task_id);
                let steps_val = call
                    .arguments
                    .get("steps")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                let parsed: Vec<ha_types::PlanStep> = steps_val
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .enumerate()
                            .filter_map(|(i, item)| {
                                let title = item.get("title")?.as_str()?.to_string();
                                let id = item
                                    .get("id")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| format!("step-{}", i + 1));
                                let status = item
                                    .get("status")
                                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                                    .unwrap_or(ha_types::PlanStepStatus::Pending);
                                Some(ha_types::PlanStep {
                                    id,
                                    title,
                                    status,
                                    previous_title: None,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                match self.update_task_plan_steps(target_tid, parsed) {
                    Ok(t) => Some(ok(json!({ "ok": true, "planSteps": t.snapshot.plan_steps }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ask.user" => {
                let caller_role = ha_types::ConsoleAgentRole::from_agent_key(holder);
                if !matches!(
                    caller_role,
                    ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
                ) {
                    return Some(err(
                        "角色边界红线：非显式 Agent（隐式/记忆 Agent）禁止调用 ask.user 直接向用户提问；请调用 ask.agent(question, options) 向派发 Ticket 的上游 Agent 提问或申请审批。"
                            .to_string(),
                    ));
                }
                // Unified Human Adjudication Gateway: Project Explicit Agents act as autonomous Managers
                // during execution/startup-diagnosis/CEO-originated work and NEVER disturb the user directly
                // for execution-phase exceptions — route unresolvable exceptions through CEO (`gp-mvp:ceo`).
                if caller_role == ha_types::ConsoleAgentRole::Explicit {
                    let originated_from_ceo = snap.creator_id.as_deref() == Some(ha_types::DEFAULT_CEO_AGENT_KEY)
                        || snap.ticket_id.as_deref().map(|t| t.starts_with("tkt-ceo-")).unwrap_or(false);
                    let is_system_diag = snap.title.contains("[启动诊断]")
                        || snap.title.contains("[生命周期守护")
                        || snap.creator_id.as_deref() == Some("framework-monitor");
                    let has_dispatched_execution = self.has_inflight_delegations(task_id);
                    if originated_from_ceo || is_system_diag || has_dispatched_execution {
                        return Some(err(format!(
                            "执行期裁决与统一出口红线：当前任务已处于执行/启动诊断阶段（或源自 CEO），项目显式 Agent 禁止直接调用 ask.user 打扰人类。请先按最正规、合架构、安全的方式自主裁决推进；仅当确实无法在正常正规安全条件下执行时，调用 approval.escalate 或 comm.send(to=\"{}\", ...) 上报 CEO，由 CEO 统一评估并决定是否向人类寻求裁决。",
                            ha_types::DEFAULT_CEO_AGENT_KEY
                        )));
                    }
                }
                let q = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .unwrap_or("请确认或补充信息");
                let options: Vec<String> = call
                    .arguments
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                item.as_str()
                                    .or_else(|| item.get("label").and_then(|v| v.as_str()))
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                match self.escalate_task_blocked_with_options(
                    task_id,
                    ha_types::ApprovalKind::Feedback,
                    q,
                    &options,
                    holder,
                ) {
                    Ok(_) => Some(ok(json!({ "waiting": true, "question": q, "options": options }).to_string())),
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "ask.agent" => {
                let q = call
                    .arguments
                    .get("question")
                    .and_then(|v| v.as_str())
                    .unwrap_or("需要上游派发者确认或审批");
                let options: Vec<String> = call
                    .arguments
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                item.as_str()
                                    .or_else(|| item.get("label").and_then(|v| v.as_str()))
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let issuer = self.resolve_ticket_issuer(snap);
                match self.escalate_task_blocked_with_options(
                    task_id,
                    ha_types::ApprovalKind::Feedback,
                    q,
                    &options,
                    holder,
                ) {
                    Ok(projected) => {
                        let _ = self.send_agent_comm(
                            holder,
                            &issuer,
                            &format!("待上游决策 / 审批（{}）", snap.title),
                            q,
                        );
                        let relay_target = projected
                            .snapshot
                            .pending_approval
                            .as_ref()
                            .map(|a| a.origin_initiator.clone())
                            .unwrap_or_else(|| issuer.clone());
                        self.append_chat(
                            "system",
                            &format!("[来自 {holder} 的待确认请求] {q}"),
                            Some(&relay_target),
                            Some(task_id),
                            &[],
                        );
                        Some(ok(json!({
                            "waiting": true,
                            "targetAgent": issuer,
                            "relayExplicitAgent": relay_target,
                            "question": q,
                            "options": options
                        })
                        .to_string()))
                    }
                    Err(e) => Some(err(e.to_string())),
                }
            }
            "turn.end" => {
                let outcome = call
                    .arguments
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded")
                    .to_string();
                let explicit_verdict = call
                    .arguments
                    .get("verdict")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase());
                let raw_summary = call
                    .arguments
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if raw_summary.is_empty() {
                    return Some(err(
                        "交还 Ticket/任务时必须携带非空 summary 字段（包含目标、结果与证据），严禁空摘要交回。"
                            .to_string(),
                    ));
                }
                let summary = raw_summary.to_string();
                let user_summary = call
                    .arguments
                    .get("userSummary")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&summary)
                    .to_string();
                let ckpt_title = call
                    .arguments
                    .get("title")
                    .and_then(|v| v.as_str())
                    .or(Some(summary.as_str()));
                if let (Some(pid), Some(auto_name)) = (
                    snap.project_id.as_deref(),
                    ha_operators::intake_op::derive_auto_project_name(ckpt_title, None, &snap.title),
                ) {
                    self.auto_rename_project_if_unlocked(pid, &auto_name);
                }
                let should_rollback = call
                    .arguments
                    .get("shouldRollback")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // Mandatory Reviewer Runtime Receipt Gate: for any Coding/Debug task (or task with
                // writeScope / file_changes), the Implicit Orchestrator MUST obtain a runtime-minted
                // `ReviewReceipt` (`verdict == "ok"`) from an independent `reviewer` before final
                // `turn.end(succeeded)`.
                // IMPORTANT: When this task still has live in-flight children/tickets
                // (`has_inflight_delegations`), `turn.end` enters Delegated Standby (it does NOT
                // finalize or return ownership) — NEVER block standby waiting on its own children!
                if !should_rollback
                    && outcome == "succeeded"
                    && ha_types::ConsoleAgentRole::from_agent_key(holder)
                        == ha_types::ConsoleAgentRole::Implicit
                    && !self.has_inflight_delegations(task_id)
                {
                    if let Err(msg) = self.check_review_receipt_gate(task_id) {
                        return Some(err(msg));
                    }
                }
                // Execution Authority Conservation Law: before a task is closed, execution authority
                // must ALWAYS have a live receiver (another agent via handoff/child task/ticket,
                // an agent creator_id on return, or the human user via ask.user/permission.request).
                // Note: creator_id == "user" is NOT a valid silent turn.end target — returning to the
                // human user MUST go through ask.user(options) or task.close.
                let has_agent_creator = snap
                    .creator_id
                    .as_deref()
                    .map(|c| !c.trim().is_empty() && c != holder && c != "user")
                    .unwrap_or(false);
                let has_parent_task = snap
                    .parent_task_id
                    .as_deref()
                    .map(|p| !p.trim().is_empty())
                    .unwrap_or(false)
                    || snap.subagent_role.is_some();
                if !should_rollback
                    && !has_agent_creator
                    && !has_parent_task
                    && snap.stage != Some(TaskStage::Closed)
                    && !self.has_inflight_delegations(task_id)
                {
                    return Some(err(
                        "执行权守恒拒绝停机：当前任务尚未关闭（stage != closed），且没有任何在途子任务、未结案 Ticket 或其他 Agent 接收方（执行权仍在你手中）。你不能静默停下来，必须选择以下合法出口之一：1) 若仍有执行工作，用 task.create / task.handoff / ticket.create 移交执行权；2) 若需用户确认、验收或授权，用 ask.user(question, options=[...]) 将执行权移交给用户；3) 若目标已全部达成且无需用户确认，用 task.close(taskId, outcome=\"succeeded\", summary=\"...\") 正式关闭任务。".to_string(),
                    ));
                }
                if should_rollback {
                    let mut rb = std::collections::BTreeMap::new();
                    rb.insert(
                        "checkpointId".into(),
                        serde_json::Value::String(format!(
                            "rb-{}",
                            &uuid::Uuid::new_v4().simple().to_string()[..8]
                        )),
                    );
                    if let Some(parent_cid) = call
                        .arguments
                        .get("rollbackToCheckpointId")
                        .and_then(|v| v.as_str())
                        .or_else(|| snap.checkpoint.as_ref().map(|c| c.checkpoint_id.as_str()))
                    {
                        rb.insert(
                            "parentCheckpointId".into(),
                            serde_json::Value::String(parent_cid.to_string()),
                        );
                    }
                    rb.insert(
                        "reason".into(),
                        serde_json::Value::String(
                            call.arguments
                                .get("rollbackReason")
                                .and_then(|v| v.as_str())
                                .unwrap_or("探索回退")
                                .to_string(),
                        ),
                    );
                    if let Some(p) = call.arguments.get("purpose").and_then(|v| v.as_str()) {
                        rb.insert("purpose".into(), serde_json::Value::String(p.to_string()));
                    }
                    rb.insert("summary".into(), serde_json::Value::String(summary.clone()));
                    if let Err(e) = self
                        .store
                        .append(&self.store.journal_path(task_id), "checkpoint.rollback", rb)
                    {
                        return Some(err(format!("checkpoint.rollback 落盘失败：{e}")));
                    }
                } else {
                    if let Err(e) = commit_checkpoint(
                        &self.store,
                        task_id,
                        CommitCheckpointInput {
                            outcome: outcome.clone(),
                            summary: summary.clone(),
                            turn_count: snap.turn_count + 1,
                            compressed: Some(CompressedCheckpoint {
                                summary: summary.clone(),
                                purpose: call
                                    .arguments
                                    .get("purpose")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                process: call
                                    .arguments
                                    .get("process")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                result: call
                                    .arguments
                                    .get("result")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string),
                                key_facts: Vec::new(),
                                artifacts: Vec::new(),
                                file_changes: turn_file_changes.to_vec(),
                            }),
                            recovery_state: None,
                        },
                    ) {
                        return Some(err(format!("checkpoint 落盘失败：{e}")));
                    }
                    let _ = self.store.ensure_hierarchical_checkpoint_index(
                        task_id,
                        0,
                        self.config.context_window_tokens,
                    );
                    let has_inflight_children = self.has_inflight_delegations(task_id);
                    if ha_types::ConsoleAgentRole::from_agent_key(holder) == ha_types::ConsoleAgentRole::Memory {
                        // Independent Memory Agent audit tasks self-close cleanly upon turn.end
                        // without waking Explicit/CEO or leaving orphan ReadyForReview items.
                        self.reconcile_plan_steps_on_terminal(task_id, &outcome);
                        if let Ok(closed_mem) = task_close_op(
                            &self.store,
                            task_id,
                            "admin",
                            &[],
                            &outcome,
                            Some(&user_summary),
                        ) {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            st.tasks.insert(task_id.to_string(), closed_mem);
                            st.queue.retain(|id| id != task_id);
                        }
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": task_id, "closed": true, "outcome": outcome }),
                        );
                    } else if has_inflight_children {
                        // Delegated Standby Law: when this parent task still has live/in-flight
                        // child tasks or open tickets, ending this coordination turn MUST NOT mark
                        // the task `ready_for_review`, MUST NOT resolve its bound ticket, and MUST
                        // NOT return ownership prematurely. It remains in delegated standby until
                        // its children finish and wake the parent for final acceptance.
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": task_id, "standbyWaitingChildren": true }),
                        );
                    } else {
                        // Ensure finished task is immediately removed from pending queue so parent
                        // `has_inflight_delegations` accurately reflects that this child has completed.
                        {
                            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
                            st.queue.retain(|id| id != task_id);
                        }
                        // Reconcile any remaining open plan steps before returning ownership
                        self.reconcile_plan_steps_on_terminal(task_id, &outcome);
                        // Return ownership back to creator FIRST so Reviewer ReviewReceipt is minted
                        // cleanly using the typed `explicit_verdict` directly (no outcome hack).
                        let _ = self.return_ownership_to_creator(
                            task_id,
                            snap,
                            holder,
                            &outcome,
                            explicit_verdict.as_deref(),
                            &user_summary,
                        );
                        // Record mandatory return summary on the bound hierarchical Ticket/Sub-Ticket:
                        // for top-level ticket-bound tasks, route through `resolve_or_reject_ticket`
                        // so Bug propagation, SSE broadcast, and originator wakeup are never bypassed.
                        if let Some(ref bound_tkt) = snap.ticket_id {
                            let is_rej = matches!(outcome.as_str(), "failed" | "stopped");
                            if snap.subagent_role.is_none() {
                                let _ = self.resolve_or_reject_ticket(
                                    bound_tkt,
                                    holder,
                                    is_rej,
                                    &user_summary,
                                );
                            } else {
                                let mut tdata = std::collections::BTreeMap::new();
                                tdata.insert("ticketId".into(), serde_json::Value::String(bound_tkt.clone()));
                                tdata.insert("actor".into(), serde_json::Value::String(holder.to_string()));
                                tdata.insert("summary".into(), serde_json::Value::String(user_summary.clone()));
                                tdata.insert(
                                    if is_rej { "reason" } else { "resolution" }.into(),
                                    serde_json::Value::String(user_summary.clone()),
                                );
                                let _ = self.store.append(
                                    &self.tickets_journal_path(),
                                    if is_rej { "ticket.rejected" } else { "ticket.resolved" },
                                    tdata,
                                );
                            }
                        }
                    }
                }
                // Strict Issuer-Only User Display Law: ONLY Explicit / CEO agents (the user-facing
                // ticket holder) may emit "assistant" summary bubbles to user chat. Non-explicit
                // agents (Implicit / Sub-agents / Memory) return their summary to their issuer
                // and NEVER directly display as "assistant" in the Explicit/CEO user chat.
                if !user_summary.trim().is_empty()
                    && matches!(
                        ha_types::ConsoleAgentRole::from_agent_key(holder),
                        ha_types::ConsoleAgentRole::Ceo | ha_types::ConsoleAgentRole::Explicit
                    )
                {
                    self.append_chat("assistant", &user_summary, Some(holder), Some(task_id), &[]);
                }
                let standby_waiting_children = !should_rollback && self.has_inflight_delegations(task_id);
                let returned_to = if !should_rollback && !standby_waiting_children {
                    snap.creator_id.as_deref().filter(|c| *c != holder)
                } else {
                    None
                };
                Some(ok(
                    json!({
                        "committed": true,
                        "outcome": outcome,
                        "standbyWaitingChildren": standby_waiting_children,
                        "returnedToCreator": returned_to,
                    })
                    .to_string(),
                ))
            }
            _ => None,
        }
    }
}
