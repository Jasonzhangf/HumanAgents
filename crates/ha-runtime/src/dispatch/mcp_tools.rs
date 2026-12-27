//! Layer-2 cold kernel tool handlers for lazy MCP discovery and invocation (`mcp.*`).
//!
//! Role-scoped policy (`MCP_ROLE_ACCESS_POLICY_TABLE`):
//! - `CEO` / `Explicit` / `Implicit` / `Memory`: Denied.
//! - `Worker` / `TechMaster` / `SubagentRole::TechMaster`: Default-ON for all configured enabled servers.
//! - `Patrol` / `Auditor` / `Reviewer` / `Design*`: Opt-in per command via `enabled_mcp_servers`.

use super::{err_text, ok_payload, BoxToolFuture, KernelToolCtx};
use crate::managed_exec::async_tool_exec::{parse_managed_tool_opts, ManagedAsyncToolRequest};
use ha_operators::fsm::turn_tool_policy_op::{resolve_tool_surface, ToolPolicyProfile};
use ha_operators::fsm::AgentErrorCode;
use ha_operators::mcp_op::{
    evaluate_mcp_role_task_scope_admission, is_mcp_permission_error_message,
    lookup_builtin_mcp_namespace_hint, resolve_effective_mcp_servers_for_role,
    resolve_mcp_event_role_manage_policy, resolve_mcp_role_access_policy,
    McpEventRoleManagePolicy, McpRoleAccessPolicy,
};
use ha_types::{
    canonical_project_id, project_id_from_agent_key, ConsoleAgentRole, ManagedExecKind,
    McpEventDeliveryMode,
};
use serde_json::{json, Value};
use std::sync::Arc;

fn is_readonly_caller(ctx: &KernelToolCtx<'_>) -> bool {
    let role = ConsoleAgentRole::from_agent_key(ctx.holder);
    let (profile, _) = resolve_tool_surface(
        role,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
        !ctx.snap.write_scope.is_empty(),
    );
    matches!(
        profile,
        ToolPolicyProfile::ReviewerSubagent
            | ToolPolicyProfile::AuditorSubagent
            | ToolPolicyProfile::DesignReadOnly
    ) || matches!(role, ConsoleAgentRole::Auditor | ConsoleAgentRole::Memory)
}

fn caller_mcp_policy(ctx: &KernelToolCtx<'_>) -> McpRoleAccessPolicy {
    let role = ConsoleAgentRole::from_agent_key(ctx.holder);
    resolve_mcp_role_access_policy(
        role,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
        !ctx.snap.write_scope.is_empty(),
    )
}

async fn configured_enabled_server_names(ctx: &KernelToolCtx<'_>) -> Vec<String> {
    let ws = ctx.snap.workspace_cwd.as_deref();
    ctx.rt
        .mcp_manager
        .list_servers(ws)
        .await
        .into_iter()
        .filter(|s| s.enabled)
        .map(|s| s.name)
        .collect()
}

pub(super) fn op_mcp_list_servers(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let policy = caller_mcp_policy(&ctx);
        if policy == McpRoleAccessPolicy::Denied {
            return Err(err_text(
                AgentErrorCode::RoleToolNotAllowed,
                "当前角色不开放 MCP 插件（仅执行 Worker 等执行角色可用）。",
            ));
        }
        let ws = ctx.snap.workspace_cwd.as_deref();
        let all_servers = ctx.rt.mcp_manager.list_servers(ws).await;
        let configured_enabled: Vec<String> = all_servers
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.name.clone())
            .collect();
        let effective = resolve_effective_mcp_servers_for_role(
            policy,
            &ctx.snap.enabled_mcp_servers,
            &configured_enabled,
        );
        if effective.is_empty() {
            let note = match policy {
                McpRoleAccessPolicy::DefaultOnConfigured => {
                    "当前未配置任何已启用的 MCP 插件。"
                }
                _ => "当前命令未选择任何 MCP 插件，默认不加载；如需使用请提示用户在输入框下方勾选。",
            };
            return ok_payload(json!({
                "servers": [],
                "note": note
            }));
        }
        let servers: Vec<_> = all_servers
            .into_iter()
            .filter(|s| effective.iter().any(|name| name == &s.name))
            .collect();
        ok_payload(json!({ "servers": servers }))
    })
}

pub(super) fn op_mcp_list_tools(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let Some(server) = ctx.args.trimmed("server") else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.list_tools requires non-empty `server`",
            ));
        };
        if let Some(native_hint) = lookup_builtin_mcp_namespace_hint(server) {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                &format!(
                    "`{server}` 是 HumanAgent 内置能力，不是外部 MCP 插件；请直接调用原生工具：{native_hint}。"
                ),
            ));
        }
        let policy = caller_mcp_policy(&ctx);
        let configured_enabled = configured_enabled_server_names(&ctx).await;
        if let Err(err) = evaluate_mcp_role_task_scope_admission(
            policy,
            &ctx.snap.enabled_mcp_servers,
            &configured_enabled,
            server,
        ) {
            return Err(err_text(AgentErrorCode::RoleToolNotAllowed, &err));
        }
        let refresh = ctx.args.bool_or("refresh", false);
        let ws = ctx.snap.workspace_cwd.as_deref();
        match ctx.rt.mcp_manager.list_tools(ws, server, refresh).await {
            Ok(tools) => ok_payload(json!({ "server": server, "tools": tools })),
            Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
        }
    })
}

pub(super) fn op_mcp_call(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let Some(server) = ctx.args.trimmed("server") else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.call requires non-empty `server`",
            ));
        };
        let Some(tool) = ctx.args.trimmed("tool") else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.call requires non-empty `tool`",
            ));
        };
        if let Some(native_hint) = lookup_builtin_mcp_namespace_hint(server) {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                &format!(
                    "`{server}` 是 HumanAgent 内置能力，不是外部 MCP 插件；请直接调用原生工具：{native_hint}。"
                ),
            ));
        }
        let policy = caller_mcp_policy(&ctx);
        let configured_enabled = configured_enabled_server_names(&ctx).await;
        if let Err(err) = evaluate_mcp_role_task_scope_admission(
            policy,
            &ctx.snap.enabled_mcp_servers,
            &configured_enabled,
            server,
        ) {
            return Err(err_text(AgentErrorCode::RoleToolNotAllowed, &err));
        }
        let arguments = ctx
            .args
            .0
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !arguments.is_object() {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.call `arguments` must be a JSON object when provided",
            ));
        }
        let (explicit_managed, wake_policy, explicit_timeout_secs) =
            parse_managed_tool_opts(&ctx)?;
        let ws = ctx.snap.workspace_cwd.clone();
        let readonly = is_readonly_caller(&ctx);
        let server_owned = server.to_string();
        let tool_owned = tool.to_string();
        let cwd = ws.clone().unwrap_or_else(|| "mcp".to_string());
        let rt = Arc::clone(ctx.rt);
        ctx.rt
            .execute_managed_async_tool(
                ManagedAsyncToolRequest {
                    task_id: ctx.task_id,
                    holder: ctx.holder,
                    kind: ManagedExecKind::McpCall,
                    command_label: format!("mcp.call({server_owned}.{tool_owned})"),
                    device: Some(server_owned.clone()),
                    cwd,
                    purpose: ctx.args.trimmed("purpose").map(String::from),
                    explicit_managed,
                    wake_policy,
                    default_timeout_secs: 600,
                    explicit_timeout_secs,
                },
                async move {
                    match rt
                        .mcp_manager
                        .call_tool(ws.as_deref(), &server_owned, &tool_owned, &arguments, readonly)
                        .await
                    {
                        Ok((ok, text)) => {
                            if ok {
                                ok_payload(json!({
                                    "server": server_owned,
                                    "tool": tool_owned,
                                    "ok": true,
                                    "output": text,
                                }))
                            } else {
                                Err(err_text(
                                    AgentErrorCode::OperationFailed,
                                    &format!(
                                        "MCP tool `{server_owned}.{tool_owned}` returned error: {text}"
                                    ),
                                ))
                            }
                        }
                        Err(err) => {
                            let code = if is_mcp_permission_error_message(&err) {
                                AgentErrorCode::RoleToolNotAllowed
                            } else {
                                AgentErrorCode::OperationFailed
                            };
                            Err(err_text(code, &err))
                        }
                    }
                },
            )
            .await
    })
}

pub(super) fn op_mcp_list_resources(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let Some(server) = ctx.args.trimmed("server") else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.list_resources requires non-empty `server`",
            ));
        };
        let policy = caller_mcp_policy(&ctx);
        let configured_enabled = configured_enabled_server_names(&ctx).await;
        if let Err(err) = evaluate_mcp_role_task_scope_admission(
            policy,
            &ctx.snap.enabled_mcp_servers,
            &configured_enabled,
            server,
        ) {
            return Err(err_text(AgentErrorCode::RoleToolNotAllowed, &err));
        }
        let ws = ctx.snap.workspace_cwd.as_deref();
        match ctx.rt.mcp_manager.list_resources(ws, server).await {
            Ok(resources) => ok_payload(json!({ "server": server, "resources": resources })),
            Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
        }
    })
}

pub(super) fn op_mcp_read_resource(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let Some(server) = ctx.args.trimmed("server") else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.read_resource requires non-empty `server`",
            ));
        };
        let Some(uri) = ctx.args.trimmed("uri") else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.read_resource requires non-empty `uri`",
            ));
        };
        let policy = caller_mcp_policy(&ctx);
        let configured_enabled = configured_enabled_server_names(&ctx).await;
        if let Err(err) = evaluate_mcp_role_task_scope_admission(
            policy,
            &ctx.snap.enabled_mcp_servers,
            &configured_enabled,
            server,
        ) {
            return Err(err_text(AgentErrorCode::RoleToolNotAllowed, &err));
        }
        let ws = ctx.snap.workspace_cwd.as_deref();
        match ctx.rt.mcp_manager.read_resource(ws, server, uri).await {
            Ok(val) => {
                let text = serde_json::to_string(&ha_operators::mcp_op::canonicalize_json_value(val))
                    .unwrap_or_else(|_| Value::Null.to_string());
                ok_payload(json!({ "server": server, "uri": uri, "content": text }))
            }
            Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
        }
    })
}

fn caller_mcp_event_policy(ctx: &KernelToolCtx<'_>) -> McpEventRoleManagePolicy {
    let role = ConsoleAgentRole::from_agent_key(ctx.holder);
    resolve_mcp_event_role_manage_policy(
        role,
        ctx.snap.policy_subagent_role(),
        ctx.snap.is_design_member(),
        !ctx.snap.write_scope.is_empty(),
    )
}

fn caller_project_id(ctx: &KernelToolCtx<'_>) -> String {
    let raw = ctx
        .snap
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| project_id_from_agent_key(ctx.holder));
    canonical_project_id(if raw.is_empty() { "global" } else { raw }).to_string()
}

pub(super) fn op_mcp_list_events(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let policy = caller_mcp_event_policy(&ctx);
        if policy == McpEventRoleManagePolicy::Denied {
            return Err(err_text(
                AgentErrorCode::RoleToolNotAllowed,
                "当前角色不开放 MCP Events 查询。",
            ));
        }
        let Some(server) = ctx.args.trimmed("server") else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.list_events requires non-empty `server`",
            ));
        };
        let refresh = ctx.args.bool_or("refresh", false);
        let ws = ctx.snap.workspace_cwd.as_deref();
        match ctx.rt.mcp_manager.list_events(ws, server, refresh).await {
            Ok(events) => ok_payload(json!({ "server": server, "events": events })),
            Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
        }
    })
}

pub(super) fn op_mcp_events_list_subscriptions(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let policy = caller_mcp_event_policy(&ctx);
        if policy == McpEventRoleManagePolicy::Denied {
            return Err(err_text(
                AgentErrorCode::RoleToolNotAllowed,
                "当前角色不开放 MCP Events 订阅查询。",
            ));
        }
        let requested_project = ctx.args.trimmed("projectId");
        let effective_project = match policy {
            McpEventRoleManagePolicy::AllowAllProjects => requested_project.map(str::to_string),
            McpEventRoleManagePolicy::AllowOwnProject | McpEventRoleManagePolicy::ReadOnly => {
                Some(caller_project_id(&ctx))
            }
            McpEventRoleManagePolicy::Denied => {
                return Err(err_text(
                    AgentErrorCode::RoleToolNotAllowed,
                    "当前角色不开放 MCP Events 订阅查询。",
                ));
            }
        };
        let server = ctx.args.trimmed("server");
        let subs = ctx
            .rt
            .mcp_events
            .list_subscriptions(effective_project.as_deref(), server);
        ok_payload(json!({ "subscriptions": subs }))
    })
}

pub(super) fn op_mcp_events_manage(ctx: KernelToolCtx<'_>) -> BoxToolFuture<'_> {
    Box::pin(async move {
        let policy = caller_mcp_event_policy(&ctx);
        if !matches!(
            policy,
            McpEventRoleManagePolicy::AllowAllProjects | McpEventRoleManagePolicy::AllowOwnProject
        ) {
            return Err(err_text(
                AgentErrorCode::RoleToolNotAllowed,
                "当前角色无权变更 MCP Events 订阅。",
            ));
        }
        let Some(action) = ctx.args.trimmed("action") else {
            return Err(err_text(
                AgentErrorCode::InvalidInput,
                "mcp.events_manage requires `action` (subscribe|unsubscribe|pause|resume)",
            ));
        };
        let caller_proj = caller_project_id(&ctx);
        let ensure_sub_scope = |sub_id: &str| -> Result<(), String> {
            if policy == McpEventRoleManagePolicy::AllowAllProjects {
                return Ok(());
            }
            let Some(existing) = ctx.rt.mcp_events.get_subscription(sub_id) else {
                return Err(format!("MCP event subscription `{sub_id}` not found"));
            };
            if existing.project_id != caller_proj {
                return Err(format!(
                    "无权操作其他项目 `{}` 的 MCP 事件订阅（当前项目：`{caller_proj}`）",
                    existing.project_id
                ));
            }
            Ok(())
        };

        match action {
            "subscribe" => {
                let Some(server) = ctx.args.trimmed("server") else {
                    return Err(err_text(
                        AgentErrorCode::InvalidInput,
                        "subscribe requires non-empty `server`",
                    ));
                };
                let Some(event_name) = ctx.args.trimmed("eventName") else {
                    return Err(err_text(
                        AgentErrorCode::InvalidInput,
                        "subscribe requires non-empty `eventName`",
                    ));
                };
                let requested_proj = ctx
                    .args
                    .trimmed("projectId")
                    .map(|p| canonical_project_id(p).to_string());
                let project_id = match policy {
                    McpEventRoleManagePolicy::AllowAllProjects => {
                        requested_proj.unwrap_or_else(|| caller_proj.clone())
                    }
                    McpEventRoleManagePolicy::AllowOwnProject => {
                        if let Some(ref p) = requested_proj {
                            if p != &caller_proj {
                                return Err(err_text(
                                    AgentErrorCode::RoleToolNotAllowed,
                                    &format!("当前角色仅允许订阅本项目 `{caller_proj}` 的 MCP 事件"),
                                ));
                            }
                        }
                        caller_proj.clone()
                    }
                    McpEventRoleManagePolicy::ReadOnly | McpEventRoleManagePolicy::Denied => {
                        return Err(err_text(
                            AgentErrorCode::RoleToolNotAllowed,
                            "当前角色不允许创建 MCP Events 订阅",
                        ));
                    }
                };
                let delivery_mode = match ctx.args.trimmed("deliveryMode") {
                    Some(raw) => match McpEventDeliveryMode::from_wire_str(raw) {
                        Some(m) => Some(m),
                        None => {
                            return Err(err_text(
                                AgentErrorCode::InvalidInput,
                                "deliveryMode must be one of push|poll|webhook",
                            ))
                        }
                    },
                    None => None,
                };
                let arguments = ctx
                    .args
                    .0
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let req = crate::mcp::events::McpEventSubscribeRequest {
                    server: server.to_string(),
                    event_name: event_name.to_string(),
                    arguments,
                    project_id: Some(project_id),
                    workspace_cwd: ctx.snap.workspace_cwd.clone(),
                    delivery_mode,
                    callback_url: ctx.args.trimmed("callbackUrl").map(ToString::to_string),
                    webhook_secret: None,
                    ttl_ms: ctx.args.0.get("ttlMs").and_then(Value::as_u64),
                    poll_interval_ms: ctx.args.0.get("pollIntervalMs").and_then(Value::as_u64),
                    cursor: None,
                };
                match ctx.rt.mcp_events.create_subscription(&ctx.rt, req).await {
                    Ok(sub) => ok_payload(json!({ "subscription": sub })),
                    Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
                }
            }
            "unsubscribe" => {
                let Some(sub_id) = ctx.args.trimmed("subscriptionId") else {
                    return Err(err_text(
                        AgentErrorCode::InvalidInput,
                        "unsubscribe requires non-empty `subscriptionId`",
                    ));
                };
                if let Err(err) = ensure_sub_scope(sub_id) {
                    return Err(err_text(AgentErrorCode::RoleToolNotAllowed, &err));
                }
                match ctx.rt.mcp_events.delete_subscription(&ctx.rt, sub_id).await {
                    Ok(removed) => ok_payload(json!({ "subscriptionId": sub_id, "removed": removed })),
                    Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
                }
            }
            "pause" => {
                let Some(sub_id) = ctx.args.trimmed("subscriptionId") else {
                    return Err(err_text(
                        AgentErrorCode::InvalidInput,
                        "pause requires non-empty `subscriptionId`",
                    ));
                };
                if let Err(err) = ensure_sub_scope(sub_id) {
                    return Err(err_text(AgentErrorCode::RoleToolNotAllowed, &err));
                }
                match ctx.rt.mcp_events.pause_subscription(sub_id).await {
                    Ok(sub) => ok_payload(json!({ "subscription": sub })),
                    Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
                }
            }
            "resume" => {
                let Some(sub_id) = ctx.args.trimmed("subscriptionId") else {
                    return Err(err_text(
                        AgentErrorCode::InvalidInput,
                        "resume requires non-empty `subscriptionId`",
                    ));
                };
                if let Err(err) = ensure_sub_scope(sub_id) {
                    return Err(err_text(AgentErrorCode::RoleToolNotAllowed, &err));
                }
                match ctx.rt.mcp_events.resume_subscription(&ctx.rt, sub_id).await {
                    Ok(sub) => ok_payload(json!({ "subscription": sub })),
                    Err(err) => Err(err_text(AgentErrorCode::OperationFailed, &err)),
                }
            }
            other => Err(err_text(
                AgentErrorCode::InvalidInput,
                &format!("unknown mcp.events_manage action `{other}`"),
            )),
        }
    })
}
