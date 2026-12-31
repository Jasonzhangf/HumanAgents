use super::{err_outcome, err_text, ok_payload, ok_text, BoxToolFuture, DispatchArgsExt, KernelToolCtx};
use crate::managed_exec::async_tool_exec::{parse_managed_tool_opts, ManagedAsyncToolRequest};
use ha_operators::fsm::AgentErrorCode;
use ha_types::ManagedExecKind;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) fn op_cluster_stabilize(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let caller_proj = ctx
            .snap
            .project_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| ha_types::project_id_from_agent_key(ctx.holder));
        let action = ctx.args.trimmed_or("action", "status");
        let reason = ctx.args.trimmed_or("reason", "manager_reversible_stabilization");
        let parsed_action = ha_operators::fsm::parse_cluster_stabilize_action(action);
        let target_pid = ctx
            .args
            .trimmed("projectId")
            .filter(|s| !s.is_empty())
            .unwrap_or(caller_proj);
        let perm = ha_operators::fsm::evaluate_cluster_stabilize_permission(
            parsed_action,
            ctx.holder,
            ctx.snap.policy_subagent_role(),
            ctx.snap.is_design_member(),
            target_pid == caller_proj,
        );
        let scope_label = match perm {
            ha_operators::fsm::ClusterStabilizeAuthDecision::Allow { scope } => scope,
            ha_operators::fsm::ClusterStabilizeAuthDecision::DenyRoleNotAllowed => {
                return err_outcome(
                    AgentErrorCode::RoleToolNotAllowed,
                    "cluster.stabilize 仅允许全局 CEO 或工作区交互 Agent（Explicit）在其各自 Scope 内调用。",
                );
            }
            ha_operators::fsm::ClusterStabilizeAuthDecision::DenyCrossProject => {
                return err_outcome(
                    AgentErrorCode::CrossProjectAccessDenied,
                    &format!(
                        "Scope 边界约束：交互 Agent（{}）仅能暂停/恢复本工作区（{}），跨工作区调度属于全局 CEO（global:ceo）Scope；若因全局资源不足受阻，请向 global:ceo 或用户报告资源瓶颈。",
                        ctx.holder, caller_proj
                    ),
                );
            }
            ha_operators::fsm::ClusterStabilizeAuthDecision::DenyGlobalOnly => {
                let detail = match parsed_action {
                    Some(ha_operators::fsm::ClusterStabilizeAction::SetNodeDrain) => {
                        "Scope 边界约束：多机节点排水调度（set_node_drain）属于全局 CEO（global:ceo）Scope。"
                    }
                    _ => {
                        "Scope 边界约束：整机电源与全局并发档位（set_power_mode）属于全局 CEO（global:ceo）Scope；单工作区交互 Agent 请在自身工作区内清理临时产物或将整机资源瓶颈上报 global:ceo。"
                    }
                };
                return err_outcome(AgentErrorCode::RoleToolNotAllowed, detail);
            }
        };
        let is_global_scope = scope_label == "global_cluster";

        match parsed_action {
            Some(ha_operators::fsm::ClusterStabilizeAction::Status) => {
                let host = ctx.rt.latest_system_metrics();
                let cluster = ctx.rt.cluster_status();
                let paused: std::collections::BTreeSet<String> = ctx
                    .rt
                    .read_scheduler()
                    .inference_pause
                    .paused_projects
                    .keys()
                    .cloned()
                    .collect();
                let projects: Vec<Value> = ctx
                    .rt
                    .list_workspace_projects_for_patrol()
                    .into_iter()
                    .filter(|(pid, _, _)| is_global_scope || pid == caller_proj)
                    .map(|(pid, name, cwd)| {
                        json!({
                            "projectId": pid,
                            "name": name,
                            "cwd": cwd,
                            "paused": paused.contains(&pid),
                        })
                    })
                    .collect();
                ok_payload(json!({
                    "ok": true,
                    "scope": scope_label,
                    "host": host,
                    "clusterPeers": cluster.peers,
                    "nodeOverrides": cluster.node_overrides,
                    "workspaces": projects,
                }))
            }
            Some(
                ha_operators::fsm::ClusterStabilizeAction::PauseWorkspace
                | ha_operators::fsm::ClusterStabilizeAction::ResumeWorkspace,
            ) => {
                if target_pid.is_empty() || ha_types::is_global_project(target_pid) {
                    return err_outcome(
                        AgentErrorCode::InvalidInput,
                        "pause_workspace/resume_workspace 需要具体的业务工作区 projectId（不能是 global）。",
                    );
                }
                let res = if parsed_action
                    == Some(ha_operators::fsm::ClusterStabilizeAction::PauseWorkspace)
                {
                    ctx.rt.pause_project(target_pid).await
                } else {
                    ctx.rt.resume_project(target_pid)
                };
                ok_payload(json!({
                    "ok": true,
                    "action": action,
                    "projectId": target_pid,
                    "reason": reason,
                    "reversible": true,
                    "result": res,
                }))
            }
            Some(ha_operators::fsm::ClusterStabilizeAction::CleanupRuntimeTemp) => {
                let min_age = ctx.args.u64_or("minAgeSecs", 1800).max(60);
                let (removed_files, freed_bytes) =
                    ctx.rt.cleanup_expired_runtime_temp_spills(min_age);
                ok_payload(json!({
                    "ok": true,
                    "action": "cleanup_runtime_temp",
                    "minAgeSecs": min_age,
                    "removedFiles": removed_files,
                    "freedBytes": freed_bytes,
                    "reversible": true,
                    "reason": reason,
                }))
            }
            Some(ha_operators::fsm::ClusterStabilizeAction::SetPowerMode) => {
                let tier_raw = ctx.args.trimmed_or("tier", "low_power");
                let tier = ha_operators::system_metrics_op::PowerTier::parse_wire(tier_raw)
                    .ok_or_else(|| {
                        err_text(
                            AgentErrorCode::InvalidInput,
                            &format!("无效的 tier `{tier_raw}`（支持 normal | low_power | ultra_low_power）"),
                        )
                    })?;
                if tier != ha_operators::system_metrics_op::PowerTier::Normal {
                    let cores = std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4);
                    let mem_mb = crate::detect_host_memory_mb();
                    if !ha_operators::system_metrics_op::is_small_machine_for_throttling(
                        cores, mem_mb,
                    ) {
                        return Err(err_text(
                            AgentErrorCode::InvalidInput,
                            "低功耗限流仅适用于小机器/边缘节点（<=4核或<8GB内存），禁止在健康多核主机上启用 low_power/ultra_low_power 限流。",
                        ));
                    }
                }
                let mut next = ctx.rt.read_config().power_mode.clone();
                next.tier = Some(tier);
                next.enabled = tier != ha_operators::system_metrics_op::PowerTier::Normal;
                if let Some(cap) = ctx.args.opt_u64("maxConcurrentTasks") {
                    next.max_concurrent_tasks = (cap as usize).clamp(1, 64);
                }
                let (saved, throttle) = ctx
                    .rt
                    .update_power_mode(next)
                    .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
                ok_payload(json!({
                    "ok": true,
                    "action": "set_power_mode",
                    "powerMode": saved,
                    "throttle": throttle,
                    "reversible": true,
                    "reason": reason,
                }))
            }
            Some(ha_operators::fsm::ClusterStabilizeAction::SetNodeDrain) => {
                let node_id = ctx
                    .args
                    .trimmed("nodeId")
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        err_text(AgentErrorCode::InvalidInput, "set_node_drain 需要非空 nodeId")
                    })?;
                let draining = ctx.args.bool_or("draining", true);
                let mut ov = ctx
                    .rt
                    .read_cluster()
                    .node_overrides
                    .get(node_id)
                    .cloned()
                    .unwrap_or_default();
                ov.draining = draining;
                if !reason.is_empty() {
                    ov.note = Some(format!("[stabilize:drain={draining}] {reason}"));
                }
                let saved = ctx
                    .rt
                    .update_node_override(node_id, ov)
                    .map_err(|e| err_text(AgentErrorCode::OperationFailed, &e))?;
                ok_payload(json!({
                    "ok": true,
                    "action": "set_node_drain",
                    "nodeId": node_id,
                    "draining": draining,
                    "override": saved,
                    "reversible": true,
                    "reason": reason,
                }))
            }
            None => err_outcome(
                AgentErrorCode::InvalidInput,
                &format!("未知的 cluster.stabilize action: {action}"),
            ),
        }
    })
}

pub(super) fn op_remote_machines(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let machines = ctx.rt.zterm_list_machines().await;
        let cluster = ctx.rt.cluster_status();
        let vault = ha_operators::vault_op::load_machine_vault(&ctx.rt.config.data_root);
        ok_payload(json!({
            "ok": true,
            "zterm": machines,
            "clusterPeers": cluster.peers,
            "vault": ha_operators::vault_op::list_vault_entries_redacted(&vault),
        }))
    })
}

pub(super) fn op_browser_nodes(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move { ok_text(ctx.rt.browser_list_nodes().await.to_string()) })
}

pub(super) fn op_browser_op(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let device = ctx.args.opt_str_any(&["device", "deviceId"]);
        let session_id = ctx.args.req_str_any_with(
            &["sessionId", "session_id"],
            "browser.op requires non-empty `sessionId`",
        )?;
        let op_val = ctx.args.raw("op").cloned().unwrap_or(Value::Null);
        let op: ha_operators::browser_bridge_op::BrowserOpKind = serde_json::from_value(op_val)
            .map_err(|e| err_text(AgentErrorCode::InvalidInput, &format!("invalid browser.op `op`: {e}")))?;
        let (explicit_managed, wake_policy, explicit_timeout_secs) =
            parse_managed_tool_opts(&ctx)?;
        let timeout_ms = ctx
            .args
            .u64("timeoutMs")
            .filter(|&ms| ms > 0)
            .or_else(|| explicit_timeout_secs.map(|s| s.saturating_mul(1_000).min(180_000)));
        let req = ha_operators::browser_bridge_op::BrowserOpRequest {
            request_id: format!("bop-{}", uuid::Uuid::new_v4()),
            session_id: session_id.to_string(),
            op,
            url: ctx.args.trimmed("url").map(String::from),
            selector: ctx.args.trimmed("selector").map(String::from),
            text: ctx.args.trimmed("text").map(String::from),
            script: ctx.args.trimmed("script").map(String::from),
            timeout_ms,
            reason: ctx.args.trimmed("reason").map(String::from),
            space_name: ctx.args.trimmed("spaceName").map(String::from),
            cdp_port: ctx
                .args
                .u64("cdpPort")
                .filter(|&p| p > 0 && p <= u16::MAX as u64)
                .map(|p| p as u16),
            requester_device_id: None,
        };
        let default_timeout_secs = timeout_ms
            .map(|ms| (ms / 1_000).saturating_add(15))
            .unwrap_or(120)
            .max(120);
        let device_owned = device.map(String::from);
        let cmd_label = format!("browser.op({op:?}, session={session_id})");
        let rt = Arc::clone(ctx.rt);
        let cwd = ctx.snap.workspace_cwd.clone().unwrap_or_else(|| "browser".to_string());
        ctx.rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: ctx.task_id,
                    holder: ctx.holder,
                    kind: ManagedExecKind::BrowserOp,
                    command_label: cmd_label,
                    device: device_owned.clone(),
                    cwd,
                    purpose: ctx.args.trimmed("purpose").map(String::from),
                    explicit_managed,
                    wake_policy,
                    default_timeout_secs,
                    explicit_timeout_secs,
                },
                async move {
                    let resp = rt.browser_exec(device_owned.as_deref(), req).await?;
                    let out = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
                    if resp.ok {
                        Ok(out)
                    } else {
                        Err(out)
                    }
                },
            )
            .await
    })
}

pub(super) fn op_browser_takeover(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let device = ctx.args.opt_str_any(&["device", "deviceId"]);
        let session_id = ctx.args.req_str_any_with(
            &["sessionId", "session_id"],
            "browser.takeover requires non-empty `sessionId`",
        )?;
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
            return ok_payload(&takeover_resp);
        }
        let (explicit_managed, wake_policy, explicit_timeout_secs) =
            parse_managed_tool_opts(&ctx)?;
        let device_owned = device.map(String::from);
        let session_id_owned = session_id.to_string();
        let reason_owned = reason.to_string();
        let rt = Arc::clone(ctx.rt);
        let cwd = ctx.snap.workspace_cwd.clone().unwrap_or_else(|| "browser".to_string());
        ctx.rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: ctx.task_id,
                    holder: ctx.holder,
                    kind: ManagedExecKind::BrowserTakeover,
                    command_label: format!("browser.takeover(session={session_id_owned})"),
                    device: device_owned,
                    cwd,
                    purpose: Some(reason_owned),
                    explicit_managed,
                    wake_policy,
                    default_timeout_secs: 300,
                    explicit_timeout_secs,
                },
                async move {
                    // Allow exec.set_timeout to extend the live takeover wait up to 1800s;
                    // the managed watcher enforces the active deadline.
                    match rt.browser_wait_takeover_resume(&session_id_owned, 1800).await {
                        Ok(resumed) => ok_payload(json!({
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
                },
            )
            .await
    })
}

pub(super) fn op_remote_exec(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let (Some(device), Some(raw_cmd)) = (
            ctx.args.opt_str_any(&["device", "deviceId", "nodeId"]),
            ctx.args.opt_str_any(&["command", "cmd"]),
        ) else {
            return err_outcome(
                AgentErrorCode::InvalidInput,
                "remote.exec requires non-empty `device` and `command`",
            );
        };
        if ha_operators::tool_ops::vdag_op::is_local_path_like_device(device) {
            return err_outcome(
                AgentErrorCode::InvalidInput,
                &format!(
                    "remote.exec `device` 必须是远端 ZTerm 节点 ID（可先调用 exec.op(action=\"machines\") 查看），不能传本地目录路径 `{device}`；本地目录执行请直接调用 exec.op(action=\"run\", command=\"cd ... && ...\")。"
                ),
            );
        }
        if let Some(reason) = ha_operators::tool_ops::detect_dangerous_shell_command(raw_cmd) {
            return err_outcome(
                AgentErrorCode::SandboxBulkDeleteDenied,
                &format!("turbo safety guard blocked remote command: {reason}"),
            );
        }
        let managed = ctx.args.bool_or("managed", false);
        let wake_policy_raw = ctx.args.opt_str_any(&["wakePolicy", "wake_policy"]);
        let wake_policy = ha_operators::fsm::parse_managed_exec_wake_policy(wake_policy_raw)
            .map_err(|e| err_text(AgentErrorCode::InvalidInput, &e))?;
        let session = ctx.args.trimmed("session").map(String::from);
        let cwd = ctx.args.trimmed("cwd").map(String::from);
        let ttl = ctx.args.trimmed("ttl").map(String::from);
        let shell_kind = ctx.rt.resolve_zterm_shell_kind_for_device(device).await;
        let use_sudo = ctx.args.alias_bool_or(&["useSudo", "use_sudo"], false);
        if use_sudo && shell_kind == ha_operators::zterm_bridge_op::ZTermShellKind::PowerShell {
            return err_outcome(
                AgentErrorCode::InvalidInput,
                "Windows PowerShell 远端节点不支持 Unix sudo 提权",
            );
        }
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
                return err_outcome(
                    AgentErrorCode::OperationFailed,
                    &format!(
                        "no sudo password found in local machine vault for `{device}`; UI password vault dialog has been triggered for user input"
                    ),
                );
            }
        } else {
            (raw_cmd.to_string(), false)
        };
        let explicit_timeout_secs = ctx.args.alias_u64(&["timeoutSec", "timeout_sec", "timeoutSecs"]);
        ctx.rt
            .execute_remote_exec_unified(
                (ctx.task_id, ctx.holder, ctx.call),
                (device, raw_cmd, effective_cmd),
                (secrets, used_vault_sudo),
                (managed, wake_policy, explicit_timeout_secs),
                crate::managed_exec::remote_exec::RemoteExecZTermOpts {
                    session,
                    cwd,
                    ttl,
                    shell_kind,
                },
            )
            .await
    })
}

pub(super) fn op_node_upgrade(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let node_id = ctx.args.req_str_any_with(
            &["nodeId", "node_id"],
            "node.upgrade requires `nodeId` (target nodeId or \"all\")",
        )?;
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
        let (explicit_managed, wake_policy, explicit_timeout_secs) =
            parse_managed_tool_opts(&ctx)?;
        let effective_http_timeout = explicit_timeout_secs
            .unwrap_or(180)
            .clamp(
                ha_operators::fsm::MIN_MANAGED_EXEC_TIMEOUT_SECS,
                ha_operators::fsm::MAX_MANAGED_EXEC_TIMEOUT_SECS,
            )
            .max(180);
        let rt = Arc::clone(ctx.rt);
        let node_id_owned = node_id.to_string();
        let cwd = ctx.snap.workspace_cwd.clone().unwrap_or_else(|| "cluster".to_string());
        ctx.rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: ctx.task_id,
                    holder: ctx.holder,
                    kind: ManagedExecKind::NodeUpgrade,
                    command_label: format!("node.upgrade({node_id_owned})"),
                    device: Some(node_id_owned),
                    cwd,
                    purpose: ctx.args.trimmed("purpose").map(String::from),
                    explicit_managed,
                    wake_policy,
                    default_timeout_secs: 180,
                    explicit_timeout_secs,
                },
                async move {
                    let resp = rt
                        .client
                        .post(&url)
                        .timeout(std::time::Duration::from_secs(effective_http_timeout))
                        .json(&payload)
                        .send()
                        .await
                        .map_err(|e| {
                            err_text(
                                AgentErrorCode::OperationFailed,
                                &format!("node.upgrade request failed: {e}"),
                            )
                        })?;
                    let status_ok = resp.status().is_success();
                    let text = resp.text().await.unwrap_or_default();
                    if status_ok {
                        ok_text(text)
                    } else {
                        Err(text)
                    }
                },
            )
            .await
    })
}

pub(super) fn op_vault_request_credential(ctx: &KernelToolCtx<'_>) -> Result<String, String> {
    let device = ctx.args.req_str_any_with(
        &["device", "deviceKey"],
        "vault.request_credential requires non-empty `device`",
    )?;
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
            let ws_root = ctx
                .snap
                .workspace_cwd
                .as_deref()
                .map(std::path::Path::new)
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            if let Ok(resolved) = ha_operators::tool_ops::check_read_path_boundary(
                ws_root,
                path_str,
                &ha_types::SandboxConfig {
                    mode: ha_types::SandboxMode::WorkspaceWrite,
                    ..Default::default()
                },
            ) {
                if let Ok(bytes) = std::fs::read(&resolved) {
                    if !bytes.is_empty() && bytes.len() <= 5 * 1024 * 1024 {
                        let ext = resolved
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("png")
                            .to_ascii_lowercase();
                        let mime = pipeline_runtime::operators::parse_gate::image_mime_for_ext(&ext)
                            .unwrap_or("image/png");
                        let b64 = ha_operators::vault_op::encode_base64(&bytes);
                        screenshot_data_url = Some(format!("data:{mime};base64,{b64}"));
                    }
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
    ok_payload(json!({
        "ok": true,
        "prompted": true,
        "deviceKey": device,
        "machineName": machine_name,
        "username": username,
        "credentialKind": cred_kind,
        "hasScreenshot": screenshot_data_url.is_some(),
    }))
}

pub(super) fn op_file_deliver(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let route = ha_operators::tool_action_tables::resolve_file_deliver_action(
            ctx.args.trimmed("action"),
        )
        .map_err(|msg| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                &msg,
            )
        })?;
        let required_arg = if route.required_arg_aliases.is_empty() {
            None
        } else {
            Some(
                ctx.args
                    .opt_str_any(route.required_arg_aliases)
                    .ok_or_else(|| {
                        ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            route
                                .missing_arg_error
                                .expect("action rows with required args must declare missing_arg_error"),
                        )
                    })?,
            )
        };
        match route.action {
            ha_operators::tool_action_tables::FileDeliverAction::List => {
                ok_payload(ctx.rt.zterm_list_deliveries_state().await)
            }
            ha_operators::tool_action_tables::FileDeliverAction::Status => {
                let id = required_arg
                    .expect("status action table row declares required attachmentId aliases");
                let val = ctx.rt.zterm_delivery_status(id).await?;
                ok_payload(val)
            }
            ha_operators::tool_action_tables::FileDeliverAction::Send => {
                let raw_path = required_arg
                    .expect("send action table row declares required path alias");
                let hint_cwd = ctx.snap.workspace_cwd.as_deref();
                let resolved = ctx
                    .rt
                    .resolve_doc_path_in_workspaces(raw_path, hint_cwd)
                    .ok_or_else(|| {
                        ha_operators::fsm::format_agent_error(
                            ha_operators::fsm::AgentErrorCode::InvalidInput,
                            &format!("找不到待投递文件：{raw_path}"),
                        )
                    })?;
                let target = ctx.args.trimmed("target").map(String::from);
                let message = ctx.args.trimmed("message").map(String::from);
                let (explicit_managed, wake_policy, explicit_timeout_secs) =
                    parse_managed_tool_opts(&ctx)?;
                let rt = Arc::clone(ctx.rt);
                let task_id_owned = ctx.task_id.to_string();
                let cwd = ctx.snap.workspace_cwd.clone().unwrap_or_else(|| "file".to_string());
                let cmd_label = format!("file.deliver(send, {})", resolved.display());
                let device_label = target.clone();
                ctx.rt
                    .execute_managed_async_tool(
                        ManagedAsyncToolRequest {
                            task_id: ctx.task_id,
                            holder: ctx.holder,
                            kind: ManagedExecKind::FileTransfer,
                            command_label: cmd_label,
                            device: device_label,
                            cwd,
                            purpose: ctx.args.trimmed("purpose").map(String::from),
                            explicit_managed,
                            wake_policy,
                            default_timeout_secs: 300,
                            explicit_timeout_secs,
                        },
                        async move {
                            let receipt = rt
                                .zterm_deliver_local_file(
                                    &resolved,
                                    target.as_deref(),
                                    message.as_deref(),
                                    Some("HumanAgent"),
                                    Some(&task_id_owned),
                                )
                                .await?;
                            ok_payload(receipt)
                        },
                    )
                    .await
            }
        }
    })
}

pub(super) fn op_file_hub(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let action = ctx.args.trimmed("action").ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                "file.hub requires `action` (config|list|put|pull|delete)",
            )
        })?;
        let hint_cwd = ctx.snap.workspace_cwd.as_deref();
        let resolved_path = ctx
            .args
            .trimmed("path")
            .and_then(|p| ctx.rt.resolve_doc_path_in_workspaces(p, hint_cwd));
        let is_transfer = ha_operators::runtime_wire_op::is_file_hub_transfer_action(action);
        if is_transfer {
            let (explicit_managed, wake_policy, explicit_timeout_secs) =
                parse_managed_tool_opts(&ctx)?;
            let rt = Arc::clone(ctx.rt);
            let action_owned = action.to_string();
            let file_name = ctx.args.trimmed("fileName").map(String::from);
            let item_id = ctx.args.alias_trimmed(&["itemId", "item_id", "id"]).map(String::from);
            let dest_dir = ctx.args.alias_trimmed(&["destDir", "dest_dir"]).map(String::from);
            let note = ctx.args.trimmed("note").map(String::from);
            let cwd = ctx.snap.workspace_cwd.clone().unwrap_or_else(|| "file".to_string());
            return ctx
                .rt
                .execute_managed_async_tool(
                    ManagedAsyncToolRequest {
                        task_id: ctx.task_id,
                        holder: ctx.holder,
                        kind: ManagedExecKind::FileTransfer,
                        command_label: format!("file.hub({action_owned})"),
                        device: None,
                        cwd,
                        purpose: ctx.args.trimmed("purpose").map(String::from),
                        explicit_managed,
                        wake_policy,
                        default_timeout_secs: 300,
                        explicit_timeout_secs,
                    },
                    async move {
                        let val = rt
                            .zterm_file_hub_op(
                                &action_owned,
                                resolved_path.as_deref(),
                                file_name.as_deref(),
                                item_id.as_deref(),
                                dest_dir.as_deref(),
                                note.as_deref(),
                            )
                            .await?;
                        ok_payload(val)
                    },
                )
                .await;
        }
        let val = ctx
            .rt
            .zterm_file_hub_op(
                action,
                resolved_path.as_deref(),
                ctx.args.trimmed("fileName"),
                ctx.args.alias_trimmed(&["itemId", "item_id", "id"]),
                ctx.args.alias_trimmed(&["destDir", "dest_dir"]),
                ctx.args.trimmed("note"),
            )
            .await?;
        ok_payload(val)
    })
}

pub(super) fn op_file_sync(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let action = ctx.args.trimmed("action").ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                "file.sync requires `action` (publish|pull|status)",
            )
        })?;
        let is_transfer = ha_operators::runtime_wire_op::is_file_sync_transfer_action(action);
        if is_transfer {
            let (explicit_managed, wake_policy, explicit_timeout_secs) =
                parse_managed_tool_opts(&ctx)?;
            let rt = Arc::clone(ctx.rt);
            let action_owned = action.to_string();
            let source = ctx.args.trimmed("source").map(String::from);
            let target = ctx.args.trimmed("target").map(String::from);
            let channel = ctx.args.trimmed("channel").map(String::from);
            let exclude = ctx.args.trimmed("exclude").map(String::from);
            let preserve = ctx.args.trimmed("preserve").map(String::from);
            let cwd = ctx.snap.workspace_cwd.clone().unwrap_or_else(|| "file".to_string());
            return ctx
                .rt
                .execute_managed_async_tool(
                    ManagedAsyncToolRequest {
                        task_id: ctx.task_id,
                        holder: ctx.holder,
                        kind: ManagedExecKind::FileTransfer,
                        command_label: format!("file.sync({action_owned})"),
                        device: target.clone(),
                        cwd,
                        purpose: ctx.args.trimmed("purpose").map(String::from),
                        explicit_managed,
                        wake_policy,
                        default_timeout_secs: 300,
                        explicit_timeout_secs,
                    },
                    async move {
                        let val = rt
                            .zterm_sync_op(
                                &action_owned,
                                source.as_deref(),
                                target.as_deref(),
                                channel.as_deref(),
                                exclude.as_deref(),
                                preserve.as_deref(),
                            )
                            .await?;
                        ok_payload(val)
                    },
                )
                .await;
        }
        let val = ctx
            .rt
            .zterm_sync_op(
                action,
                ctx.args.trimmed("source"),
                ctx.args.trimmed("target"),
                ctx.args.trimmed("channel"),
                ctx.args.trimmed("exclude"),
                ctx.args.trimmed("preserve"),
            )
            .await?;
        ok_payload(val)
    })
}

pub(super) fn op_image_generate(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let prompt = ctx.args.trimmed("prompt").ok_or_else(|| {
            ha_operators::fsm::format_agent_error(
                ha_operators::fsm::AgentErrorCode::InvalidInput,
                "image.generate requires non-empty `prompt`",
            )
        })?;
        let reference_images = ctx
            .args
            .raw("referenceImages")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let (explicit_managed, wake_policy, explicit_timeout_secs) =
            parse_managed_tool_opts(&ctx)?;
        let req = crate::image_gen::ImageGenerateArgs {
            prompt: prompt.to_string(),
            reference_images,
            size: ctx.args.trimmed("size").map(ToString::to_string),
            aspect_ratio: ctx
                .args
                .alias_trimmed(&["aspectRatio", "aspect_ratio"])
                .map(ToString::to_string),
            quality: ctx.args.trimmed("quality").map(ToString::to_string),
            transparent_background: ctx
                .args
                .alias_bool_or(&["transparentBackground", "transparent_background"], false),
            output_path: ctx
                .args
                .alias_trimmed(&["outputPath", "output_path"])
                .map(ToString::to_string),
            provider_id: ctx
                .args
                .alias_trimmed(&["providerId", "provider_id"])
                .map(ToString::to_string),
            model: ctx.args.trimmed("model").map(ToString::to_string),
            deliver_to_mobile: ctx
                .args
                .raw("deliverToMobile")
                .or_else(|| ctx.args.raw("deliver_to_mobile"))
                .and_then(Value::as_bool),
            timeout_secs: Some(explicit_timeout_secs.unwrap_or(600).max(600)),
        };
        let hint_cwd = ctx.snap.workspace_cwd.clone();
        let rt = Arc::clone(ctx.rt);
        let task_id_owned = ctx.task_id.to_string();
        let cwd = hint_cwd.clone().unwrap_or_else(|| "image".to_string());
        let cmd_label = format!(
            "image.generate({})",
            pipeline_runtime::operators::parse_gate::truncate_chars(&req.prompt, 80, "").0
        );
        ctx.rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: ctx.task_id,
                    holder: ctx.holder,
                    kind: ManagedExecKind::ImageGenerate,
                    command_label: cmd_label,
                    device: None,
                    cwd,
                    purpose: ctx.args.trimmed("purpose").map(String::from),
                    explicit_managed,
                    wake_policy,
                    default_timeout_secs: 300,
                    explicit_timeout_secs,
                },
                async move {
                    let res = rt
                        .generate_and_deliver_image(&task_id_owned, hint_cwd.as_deref(), req)
                        .await?;
                    ok_payload(res)
                },
            )
            .await
    })
}

fn ensure_cua_executor_role(ctx: &KernelToolCtx<'_>) -> Result<(), String> {
    super::require_tool_capability(
        ctx,
        |cap| cap.cua_desktop_exec,
        "内置桌面操作工具（cua.*）仅向执行 Worker 与 TechMaster 开放。",
    )
}

pub(super) fn op_cua_op(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        ensure_cua_executor_role(&ctx)?;
        let op = ctx.args.trimmed("op").ok_or_else(|| {
            err_text(AgentErrorCode::InvalidInput, "cua.op requires non-empty `op`")
        })?;
        let params = ctx
            .args
            .raw("params")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !params.is_object() {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "cua.op `params` must be a JSON object when provided",
            ));
        }
        let args = json!({ "op": op, "params": params });
        let (explicit_managed, wake_policy, explicit_timeout_secs) =
            parse_managed_tool_opts(&ctx)?;
        let rt = Arc::clone(ctx.rt);
        let cwd = ctx.snap.workspace_cwd.clone().unwrap_or_else(|| "desktop".to_string());
        let cmd_label = format!("cua.op({op})");
        ctx.rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: ctx.task_id,
                    holder: ctx.holder,
                    kind: ManagedExecKind::CuaOp,
                    command_label: cmd_label,
                    device: None,
                    cwd,
                    purpose: ctx.args.trimmed("purpose").map(String::from),
                    explicit_managed,
                    wake_policy,
                    default_timeout_secs: 300,
                    explicit_timeout_secs,
                },
                async move {
                    match rt.cua_bridge.call("cua_op", &args).await {
                        Ok((true, text)) => ok_text(text),
                        Ok((false, text)) => Err(err_text(AgentErrorCode::OperationFailed, &text)),
                        Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
                    }
                },
            )
            .await
    })
}

pub(super) fn op_cua_batch(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        ensure_cua_executor_role(&ctx)?;
        let ops = ctx
            .args
            .raw("ops")
            .cloned()
            .filter(Value::is_array)
            .ok_or_else(|| {
                err_text(AgentErrorCode::InvalidInput, "cua.batch requires array `ops`")
            })?;
        let ops_len = ops.as_array().map(|a| a.len()).unwrap_or(0);
        let stop_on_error = ctx.args.bool_or("stopOnError", true);
        let release_held_on_error = ctx.args.bool_or("releaseHeldOnError", true);
        let args = json!({
            "ops": ops,
            "stopOnError": stop_on_error,
            "releaseHeldOnError": release_held_on_error,
        });
        let (explicit_managed, wake_policy, explicit_timeout_secs) =
            parse_managed_tool_opts(&ctx)?;
        let rt = Arc::clone(ctx.rt);
        let cwd = ctx.snap.workspace_cwd.clone().unwrap_or_else(|| "desktop".to_string());
        ctx.rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: ctx.task_id,
                    holder: ctx.holder,
                    kind: ManagedExecKind::CuaOp,
                    command_label: format!("cua.batch({ops_len} ops)"),
                    device: None,
                    cwd,
                    purpose: ctx.args.trimmed("purpose").map(String::from),
                    explicit_managed,
                    wake_policy,
                    default_timeout_secs: 300,
                    explicit_timeout_secs,
                },
                async move {
                    match rt.cua_bridge.call("cua_batch", &args).await {
                        Ok((true, text)) => ok_text(text),
                        Ok((false, text)) => Err(err_text(AgentErrorCode::OperationFailed, &text)),
                        Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
                    }
                },
            )
            .await
    })
}

pub(super) fn op_cua_reset(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        ensure_cua_executor_role(&ctx)?;
        match ctx.rt.cua_bridge.call("cua_reset", &json!({})).await {
            Ok((true, text)) => ok_text(text),
            Ok((false, text)) => Err(err_text(AgentErrorCode::OperationFailed, &text)),
            Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
        }
    })
}

fn finish_vscreen_tool_result(status: u16, val: Value) -> Result<String, String> {
    let ok = (200..300).contains(&status)
        && val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let text = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
    if ok {
        Ok(text)
    } else {
        Err(text)
    }
}

fn call_args_value(ctx: &KernelToolCtx<'_>) -> Value {
    serde_json::to_value(&ctx.call.arguments).unwrap_or_else(|_| json!({}))
}

fn run_managed_vscreen_op<'a, F, Fut>(
    ctx: KernelToolCtx<'a>,
    label: &'static str,
    invoke: F,
) -> BoxToolFuture<'a>
where
    F: FnOnce(Arc<crate::KernelRuntime>, Value) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = (u16, Value)> + Send + 'static,
{
    Box::pin(async move {
        let (explicit_managed, wake_policy, explicit_timeout_secs) =
            parse_managed_tool_opts(&ctx)?;
        let args_val = call_args_value(&ctx);
        let device = ctx.args.trimmed("targetDevice").map(String::from);
        let rt = Arc::clone(ctx.rt);
        let cwd = ctx
            .snap
            .workspace_cwd
            .clone()
            .unwrap_or_else(|| "vscreen".to_string());
        ctx.rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: ctx.task_id,
                    holder: ctx.holder,
                    kind: ManagedExecKind::VscreenOp,
                    command_label: label.to_string(),
                    device,
                    cwd,
                    purpose: ctx.args.trimmed("purpose").map(String::from),
                    explicit_managed,
                    wake_policy,
                    default_timeout_secs: 120,
                    explicit_timeout_secs,
                },
                async move {
                    let (status, val) = invoke(rt, args_val).await;
                    finish_vscreen_tool_result(status, val)
                },
            )
            .await
    })
}

pub(super) fn op_vscreen_create(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    run_managed_vscreen_op(ctx, "vscreen.create", |rt, args| async move {
        rt.vscreen_create(args, false).await
    })
}

pub(super) fn op_vscreen_destroy(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let (status, val) = ctx.rt.vscreen_destroy(call_args_value(&ctx), false).await;
        finish_vscreen_tool_result(status, val)
    })
}

pub(super) fn op_vscreen_launch_app(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    run_managed_vscreen_op(ctx, "vscreen.launch_app", |rt, args| async move {
        rt.vscreen_launch_app(args, false).await
    })
}

pub(super) fn op_vscreen_observe(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    run_managed_vscreen_op(ctx, "vscreen.observe", |rt, args| async move {
        rt.vscreen_observe(args, false).await
    })
}

pub(super) fn op_vscreen_act(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    run_managed_vscreen_op(ctx, "vscreen.act", |rt, args| async move {
        rt.vscreen_act(args, false).await
    })
}

pub(super) fn op_vscreen_status(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let target = ctx.args.trimmed("targetDevice");
        let (status, val) = ctx.rt.vscreen_status(target, false).await;
        finish_vscreen_tool_result(status, val)
    })
}

pub(super) fn op_android_list_apps(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let (status, val) = ctx.rt.android_list_apps().await;
        finish_vscreen_tool_result(status, val)
    })
}

pub(super) fn op_android_a11y(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    run_managed_vscreen_op(ctx, "android.a11y", |rt, args| async move {
        rt.android_a11y_action(args, false).await
    })
}

pub(super) fn op_android_browser_search(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let query = ctx.args.req_str_any_with(
            &["query", "q"],
            "android.browser_search requires non-empty `query`",
        )?;
        let engine = ctx.args.trimmed("engine");
        let max_results = ctx.args.u64("maxResults").map(|n| n as usize);
        let (status, val) = ctx
            .rt
            .android_browser_search(query, engine, max_results)
            .await;
        finish_vscreen_tool_result(status, val)
    })
}

pub(super) fn op_android_export_visible(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let (status, val) = ctx
            .rt
            .android_export_visible(&call_args_value(&ctx))
            .await;
        finish_vscreen_tool_result(status, val)
    })
}
