use super::*;

pub(crate) fn normalize_ticket_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "simple" => "simple",
        "fast" => "fast",
        "search" => "search",
        "discussion" => "discussion",
        "bug" => "bug",
        "debug" => "debug",
        "feature" => "feature",
        "dev" => "dev",
        "work" => "work",
        _ => "feature",
    }
}

fn notify_push_op(
    store: &mut UiV2AppStore,
    notice: impl Into<String>,
    tag: &str,
    resource: &str,
    target_id: &str,
    op: &str,
    extra: &str,
) {
    store.remote_flags.status_notice = Some(notice.into());
    if store.live_sync_enabled {
        push_op_json(store, tag, resource, target_id, op, extra);
    }
}

fn active_or_global_pid(store: &UiV2AppStore) -> String {
    if store.active_project_id.is_empty() {
        "global".to_string()
    } else {
        store.active_project_id.clone()
    }
}

fn resolve_provider_kind(store: &UiV2AppStore, pid: &str, raw_kind: &str) -> String {
    if !raw_kind.trim().is_empty() {
        return raw_kind.trim().to_string();
    }
    store
        .provider_pool
        .iter()
        .find(|p| p.id == pid)
        .map(|p| p.kind.clone())
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| "http".to_string())
}

pub(crate) fn serialize_role_routing_map(map: &BTreeMap<String, RoleRoutingSlot>) -> String {
    let mut out = String::from("{");
    for (idx, (role, slot)) in map.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&q(role));
        out.push_str(":{");
        let mut sep = false;
        let mut push_kv = |k: &str, v: &str| {
            if v.trim().is_empty() {
                return;
            }
            if sep {
                out.push(',');
            }
            sep = true;
            out.push_str(&q(k));
            out.push(':');
            out.push_str(&q(v.trim()));
        };
        push_kv("provider", &slot.provider);
        push_kv("model", &slot.model);
        push_kv("effort", &slot.effort);
        push_kv("failoverStrategy", &slot.failover_strategy);
        push_kv("fallbackProvider", &slot.fallback_provider);
        push_kv("fallbackModel", &slot.fallback_model);
        out.push('}');
    }
    out.push('}');
    out
}

fn serialize_mcp_server_config(srv: &McpServerRow) -> String {
    let args_json = format!(
        "[{}]",
        srv.args.iter().map(|a| q(a)).collect::<Vec<_>>().join(",")
    );
    let mut body = format!(
        "{{\"transport\":{},\"enabled\":{},\"args\":{args_json}",
        q(&srv.transport),
        if srv.enabled { "true" } else { "false" }
    );
    for (k, v) in [
        ("command", srv.command.trim()),
        ("url", srv.url.trim()),
        ("description", srv.description.trim()),
    ] {
        if !v.is_empty() {
            body.push_str(&format!(",\"{k}\":{}", q(v)));
        }
    }
    body.push('}');
    body
}

/// Unified table-aligned dispatcher for V1 parity domain operations across all panels and settings.
pub fn on_generic_backend_op(
    store: &mut UiV2AppStore,
    resource: &str,
    target_id: &str,
    op: &str,
    arg1: &str,
    arg2: &str,
    arg3: &str,
) {
    match (resource, op) {
        ("client", "status_notice") => {
            let msg = arg1.trim();
            if !msg.is_empty() {
                store.remote_flags.status_notice = Some(msg.to_string());
            }
        }
        ("task", "approve") => {
            let tid = target_id.trim();
            if !tid.is_empty() {
                let decision = if arg2.trim() == "reject" {
                    "reject"
                } else {
                    "approve"
                };
                let note = arg1.trim();
                let extra = if note.is_empty() {
                    format!("\"decision\":{},\"actor\":\"human\"", q(decision))
                } else {
                    format!(
                        "\"decision\":{},\"actor\":\"human\",\"note\":{}",
                        q(decision),
                        q(note)
                    )
                };
                if store.live_sync_enabled {
                    push_op_json(
                        store,
                        &format!("op:task.approve:{tid}"),
                        "task",
                        tid,
                        "approve",
                        &extra,
                    );
                }
                store.approval_items.retain(|it| it.id != tid);
                store.approval_selection.remove(tid);
                let action_lbl = if decision == "reject" {
                    "驳回"
                } else {
                    "批准"
                };
                let note_suffix = if note.is_empty() {
                    String::new()
                } else {
                    format!("（{note}）")
                };
                store.remote_flags.status_notice =
                    Some(format!("已{action_lbl}任务 `{tid}`{note_suffix}"));
            }
        }
        ("mcp", "toggle_select") => {
            let name = target_id.trim();
            if !name.is_empty() {
                if store.selected_mcp_servers.iter().any(|s| s == name) {
                    store.selected_mcp_servers.retain(|s| s != name);
                    store.remote_flags.status_notice = Some(format!("已取消本轮挂载 MCP `{name}`"));
                } else {
                    store.selected_mcp_servers.push(name.to_string());
                    store.selected_mcp_servers.sort();
                    store.selected_mcp_servers.dedup();
                    store.remote_flags.status_notice =
                        Some(format!("已按需勾选 MCP `{name}`（随下一轮指令启用）"));
                }
            }
        }
        ("mcp", "probe") => {
            let name = target_id.trim();
            if !name.is_empty() {
                store.remote_flags.status_notice = Some(format!("正在连接并探活 MCP 服务 `{name}`..."));
                if store.live_sync_enabled {
                    let (qs, enc) = (active_workspace_cwd_query(store), urlencode_component(name));
                    push_post_raw(store, &format!("mcp_op:probe:{name}"), &format!("api/mcp/servers/{enc}/probe{qs}"), "mcp.probe", "{}".to_string());
                }
            }
        }
        ("mcp", "import") => {
            let name = target_id.trim();
            let src = if arg1.trim().is_empty() { "claude" } else { arg1.trim() };
            if !name.is_empty() {
                store.remote_flags.status_notice = Some(format!("正在从 `{src}` 导入 MCP 服务 `{name}`..."));
                if store.live_sync_enabled {
                    let mut body = format!("{{\"sourceKind\":{},\"name\":{}", q(src), q(name));
                    if let Some(cwd) = active_workspace_cwd(store) {
                        body.push_str(&format!(",\"workspaceCwd\":{}", q(cwd)));
                    }
                    body.push('}');
                    push_post_raw(store, &format!("mcp_op:import:{name}"), "api/mcp/import", "mcp.import", body);
                } else {
                    for c in &mut store.mcp_candidates {
                        if c.name == name && c.source_kind == src {
                            c.already_configured = true;
                        }
                    }
                }
            }
        }
        ("mcp", "upsert") => {
            let name = target_id.trim();
            let transport = if arg1.trim() == "streamable_http" { "streamable_http" } else { "stdio" };
            let cmd_or_url = arg2.trim();
            let args: Vec<String> = arg3.split_whitespace().filter(|s| !s.is_empty()).map(str::to_string).collect();
            if !name.is_empty() && !cmd_or_url.is_empty() {
                let row = McpServerRow {
                    name: name.to_string(),
                    enabled: true,
                    transport: transport.to_string(),
                    command: if transport == "stdio" { cmd_or_url.to_string() } else { String::new() },
                    args,
                    url: if transport == "streamable_http" { cmd_or_url.to_string() } else { String::new() },
                    description: String::new(),
                    connected: false,
                    cached_tool_count: 0,
                    last_error: None,
                };
                let body = serialize_mcp_server_config(&row);
                if let Some(existing) = store.mcp_servers.iter_mut().find(|s| s.name == name) {
                    *existing = row;
                } else {
                    store.mcp_servers.push(row);
                }
                store.remote_flags.status_notice = Some(format!("已保存 MCP 服务 `{name}` ({transport})"));
                if store.live_sync_enabled {
                    let enc = urlencode_component(name);
                    push_put_raw(store, &format!("mcp_op:put:{name}"), &format!("api/mcp/servers/{enc}"), "mcp.put", body);
                }
            }
        }
        ("mcp", "set_enabled") => {
            let name = target_id.trim();
            let en = arg1 == "true" || arg1 == "1";
            let mut body_opt = None;
            if let Some(srv) = store.mcp_servers.iter_mut().find(|s| s.name == name) {
                srv.enabled = en;
                body_opt = Some(serialize_mcp_server_config(srv));
            }
            if !en {
                store.selected_mcp_servers.retain(|s| s != name);
            }
            store.remote_flags.status_notice = Some(format!("MCP 服务 `{name}` 已{}", if en { "启用" } else { "停用" }));
            if !name.is_empty() && store.live_sync_enabled {
                let enc = urlencode_component(name);
                let body = body_opt.unwrap_or_else(|| format!("{{\"enabled\":{}}}", if en { "true" } else { "false" }));
                push_put_raw(store, &format!("mcp_op:put:{name}"), &format!("api/mcp/servers/{enc}"), "mcp.put", body);
            }
        }
        ("mcp", "delete") => {
            let name = target_id.trim();
            store.mcp_servers.retain(|s| s.name != name);
            store.selected_mcp_servers.retain(|s| s != name);
            store.remote_flags.status_notice = Some(format!("已删除 MCP 服务 `{name}`"));
            if !name.is_empty() && store.live_sync_enabled {
                let enc = urlencode_component(name);
                push_delete_raw(store, &format!("mcp_op:del:{name}"), &format!("api/mcp/servers/{enc}"), "mcp.delete");
            }
        }
        ("runtime", "resolve_startup_gate") => {
            let allow = arg1 == "true" || arg1 == "1";
            store.startup_gate_reason = None;
            let msg = if allow { "已放行启动推理门禁，恢复自动推理" } else { "已确认保持暂停空闲模式" };
            notify_push_op(store, msg, "op:runtime.resolve_startup_gate", "runtime", "global", "resolve_startup_gate", &format!("\"allowInference\":{}", if allow { "true" } else { "false" }));
        }
        ("intake", "stop") => {
            let rid = target_id.trim();
            if !rid.is_empty() {
                store.active_intakes.retain(|i| i.request_id != rid);
                store.pending_submission = None;
                notify_push_op(store, "已发送停止接入指令", &format!("op:intake.stop:{rid}"), "intake", rid, "stop", &format!("\"requestId\":{}", q(rid)));
            }
        }
        ("runtime", "stop_agent") => {
            let ak = if target_id.is_empty() { store.active_agent_key.clone() } else { target_id.to_string() };
            notify_push_op(store, format!("已发送停止指令给会话 `{ak}`"), &format!("op:runtime.stop_agent:{ak}"), "runtime", &ak, "stop_agent", &format!("\"agentKey\":{},\"reason\":\"ui-v2-stop\"", q(&ak)));
        }
        ("runtime", "set_busy_input_mode") => {
            let mode = if arg1 == "steer" { "steer" } else { "queue" };
            store.busy_input_mode = mode.to_string();
            notify_push_op(store, format!("忙碌输入策略已切换为 `{mode}`"), "op:runtime.set_busy_input_mode", "runtime", "global", "set_busy_input_mode", &format!("\"mode\":{}", q(mode)));
        }
        ("chat_queue", "steer") | ("chat_queue", "delete") | ("chat_queue", "edit") => {
            let item_id = target_id.trim();
            if !item_id.is_empty() {
                let notice = if op == "edit" {
                    let next_txt = arg1.trim();
                    if let Some(it) = store.queued_prompt_items.iter_mut().find(|x| x.id == item_id) {
                        it.text = next_txt.to_string();
                    }
                    format!("已更新排队指令 `{item_id}`")
                } else {
                    store.queued_prompt_items.retain(|x| x.id != item_id);
                    if op == "steer" {
                        format!("已将排队指令 `{item_id}` 立即注入当前运行轮次")
                    } else {
                        format!("已移除排队指令 `{item_id}`")
                    }
                };
                store.queued_prompts = store.queued_prompt_items.iter().map(|x| x.text.clone()).collect();
                let extra = if op == "edit" { format!("\"text\":{}", q(arg1.trim())) } else { String::new() };
                notify_push_op(store, notice, &format!("op:chat_queue.{op}"), "chat_queue", item_id, op, &extra);
            }
        }
        ("agent", "session_fork") => {
            if let Ok(seq) = arg1.parse::<u64>() {
                let ak = store.active_agent_key.clone();
                notify_push_op(store, format!("已从序号 #{seq} 创建分叉会话分支"), &format!("op:agent.session_fork:{ak}"), "agent", &ak, "session_fork", &format!("\"seq\":{seq}"));
            }
        }
        ("agent", "session_remove") => {
            if let Ok(seq) = arg1.trim().parse::<u64>() {
                let ak = if target_id.trim().is_empty() { store.active_agent_key.clone() } else { target_id.trim().to_string() };
                let slot_key = ha_types::effective_session_slot_key(&ak, Some(&store.active_session_id));
                if let Some(turns) = store.session_turns.get_mut(&slot_key) {
                    turns.retain(|t| t.seq != Some(seq));
                }
                if ha_types::is_main_session_id(&store.active_session_id) {
                    store.ceo_turns.retain(|t| t.seq != Some(seq));
                    for turns in store.project_turns.values_mut() {
                        turns.retain(|t| t.seq != Some(seq));
                    }
                }
                let sid_json = format!("\"seq\":{seq},\"sessionId\":{}", q(&store.active_session_id));
                notify_push_op(store, format!("已移除会话 `{ak}` 序号 #{seq} 轮次"), &format!("op:agent.session_remove:{ak}"), "agent", &ak, "session_remove", &sid_json);
            }
        }
        ("agent", "remove_path") => {
            let clean = arg1.trim();
            if !clean.is_empty() {
                store.allowed_paths.retain(|p| p != clean);
                let ak = store.active_agent_key.clone();
                notify_push_op(store, format!("已移除免审批目录 `{clean}`"), "op:agent.remove_path", "agent", &ak, "remove_path", &format!("\"path\":{}", q(clean)));
            }
        }
        ("agent", "pause") => {
            let paused = arg1 == "true" || arg1 == "1";
            notify_push_op(store, format!("已{} Agent `{target_id}`", if paused { "暂停" } else { "恢复" }), &format!("op:agent.pause:{target_id}"), "agent", target_id, "pause", &format!("\"paused\":{}", if paused { "true" } else { "false" }));
        }
        ("agent", "comm") => {
            let (to_ak, body) = (arg1.trim(), arg2.trim());
            if !to_ak.is_empty() && !body.is_empty() {
                let from_ak = store.active_agent_key.clone();
                let subj = if arg3.trim().is_empty() { "UI V2 跨会话协同指令" } else { arg3.trim() };
                notify_push_op(store, format!("已向 `{to_ak}` 发送跨 Agent 协同消息"), "op:agent.comm", "agent", &from_ak, "comm", &format!("\"toAgentKey\":{},\"subject\":{},\"body\":{}", q(to_ak), q(subj), q(body)));
            }
        }
        ("agent", "add_ticket") => {
            let (title, kind) = (arg1.trim(), normalize_ticket_kind(arg2));
            if !title.is_empty() {
                let ak = if store.active_agent_key.starts_with("global:") && !store.active_project_id.is_empty() && store.active_project_id != "global" {
                    store.active_project().map(|p| p.explicit_agent_key.clone()).unwrap_or_else(|| format!("{}:explicit", store.active_project_id))
                } else {
                    store.active_agent_key.clone()
                };
                if store.live_sync_enabled {
                    notify_push_op(store, format!("正在向守护进程提交 `{kind}` 工单：{title}..."), "op:agent.add_ticket", "agent", &ak, "add_ticket", &format!("\"title\":{},\"ticket\":{},\"kind\":{}", q(title), q(title), q(kind)));
                } else {
                    store.tickets.insert(0, TicketLedgerRow {
                        ticket_id: "NEW".to_string(),
                        title: title.to_string(),
                        status: "open".to_string(),
                        owner_agent_key: Some(ak),
                        task_id: None,
                        summary: format!("{kind} · 新建结构化工单"),
                    });
                    store.remote_flags.status_notice = Some(format!("已创建工单：{title}"));
                }
            }
        }
        ("ticket", "resolve") => {
            let note = if arg1.trim().is_empty() { "UI V2 确认完结" } else { arg1.trim() };
            for t in &mut store.tickets {
                if t.ticket_id == target_id {
                    t.status = "resolved".to_string();
                }
            }
            notify_push_op(store, format!("工单 `{target_id}` 已完结"), &format!("op:ticket.resolve:{target_id}"), "ticket", target_id, "resolve", &format!("\"resolution\":{}", q(note)));
        }
        ("ticket", "audit") => {
            notify_push_op(store, format!("已对工单 `{target_id}` 发起独立审计"), &format!("op:ticket.audit:{target_id}"), "ticket", target_id, "audit", "");
        }
        ("workspace", "create_project") => {
            let ws_id = if target_id.is_empty() {
                store.workspaces.first().map(|w| w.id.clone()).unwrap_or_else(|| "global".to_string())
            } else {
                target_id.to_string()
            };
            let proj_name = arg1.trim();
            notify_push_op(store, format!("正在工作区 `{ws_id}` 下新建项目 `{proj_name}`..."), "op:workspace.create_project", "workspace", &ws_id, "create_project", &format!("\"name\":{}", q(proj_name)));
        }
        ("workspace", "delete") => {
            store.workspaces.retain(|w| w.id != target_id);
            let extra = if arg1 == "force" { "\"force\":true" } else { "" };
            notify_push_op(store, format!("已从列表移除工作区 `{target_id}`（不删磁盘文件）"), "op:workspace.delete", "workspace", target_id, "delete", extra);
        }
        ("project", "pause") => {
            let paused = arg1 == "true" || arg1 == "1";
            if let Some(p) = store.projects.iter_mut().find(|p| p.id == target_id) {
                p.paused = paused;
            }
            notify_push_op(store, format!("项目 `{target_id}` 已{}", if paused { "暂停调度" } else { "恢复调度" }), "op:project.pause", "project", target_id, "pause", &format!("\"paused\":{}", if paused { "true" } else { "false" }));
        }
        ("project", "update") => {
            let high_c = arg1 == "true" || arg1 == "1";
            let max_c = arg2.trim().parse::<u32>().unwrap_or(4).clamp(1, 32);
            let berserk = arg3 == "true" || arg3 == "1";
            if let Some(p) = store.projects.iter_mut().find(|p| p.id == target_id) {
                p.high_concurrency = high_c;
                p.max_concurrency = max_c;
                p.berserk_mode = berserk;
            }
            let notice = format!(
                "已更新项目 `{target_id}` 并发配置：Swarm {} · 上限 {max_c} · 狂暴模式 {}",
                if high_c { "开启" } else { "关闭" },
                if berserk { "开启" } else { "关闭" }
            );
            let extra = format!(
                "\"highConcurrency\":{},\"maxConcurrency\":{max_c},\"berserkMode\":{}",
                if high_c { "true" } else { "false" },
                if berserk { "true" } else { "false" }
            );
            notify_push_op(store, notice, "op:project.update", "project", target_id, "update", &extra);
        }
        ("project", "delete") => {
            store.projects.retain(|p| p.id != target_id);
            notify_push_op(store, format!("已从工作区移除项目 `{target_id}`"), "op:project.delete", "project", target_id, "delete", "");
        }
        ("bug", "create") => {
            let sev = if arg1.trim().is_empty() { "P1" } else { arg1.trim() };
            let title = arg2.trim();
            let kind = if arg3.trim().is_empty() { "bug" } else { arg3.trim() };
            if !title.is_empty() {
                let pid = active_or_global_pid(store);
                if store.live_sync_enabled {
                    notify_push_op(store, format!("正在登记新 {kind} ({sev})：{title}..."), "op:bug.create", "bug", "new", "create", &format!("\"projectId\":{},\"severity\":{},\"kind\":{},\"title\":{}", q(&pid), q(sev), q(kind), q(title)));
                } else {
                    store.bugs.insert(0, BugLedgerItem {
                        id: "NEW".to_string(),
                        severity: sev.to_ascii_uppercase(),
                        title: title.to_string(),
                        source_note: format!("{kind} · open"),
                        dispatched: false,
                    });
                    store.remote_flags.status_notice = Some(format!("已登记新 {kind} ({sev})：{title}"));
                }
            }
        }
        ("daemon", "permission_activate") => {
            let perm_id = if target_id.trim().is_empty() { arg1.trim() } else { target_id.trim() };
            if !perm_id.is_empty() {
                notify_push_op(store, format!("正在请求系统权限 `{perm_id}` 授权引导..."), &format!("op:daemon.permission_activate:{perm_id}"), "daemon", perm_id, "permission_activate", &format!("\"id\":{}", q(perm_id)));
            }
        }
        ("daemon", "restart") => {
            let tid = if target_id.trim().is_empty() { "local" } else { target_id.trim() };
            notify_push_op(store, "正在向守护进程发起无损冻结并自重启...", "op:daemon.restart", "daemon", tid, "restart", "");
        }
        ("bug", "reopen") => {
            for b in &mut store.bugs {
                if b.id == target_id {
                    b.dispatched = false;
                }
            }
            notify_push_op(store, format!("已重新打开缺陷 `{target_id}`"), "op:bug.reopen", "bug", target_id, "reopen", "\"reason\":\"reopened from UI V2\"");
        }
        ("patrol", "trigger") => {
            notify_push_op(store, format!("已立即触发巡检任务 `{target_id}`"), "op:patrol.trigger", "patrol", target_id, "trigger", "");
        }
        ("memory", "reconcile_run") => {
            let pid = active_or_global_pid(store);
            notify_push_op(store, "已触发全局长期记忆对账与冲突归并任务", "op:memory.reconcile_run", "memory", &pid, "reconcile_run", &format!("\"projectId\":{}", q(&pid)));
        }
        ("design", "create") => {
            let (title, goal) = (arg1.trim(), arg2.trim());
            if !goal.is_empty() {
                let pid = active_or_global_pid(store);
                store.remote_flags.status_notice = Some("正在创建并启动多模型协同设计会话...".to_string());
                if store.live_sync_enabled {
                    let mut parts_json = String::from("[");
                    for idx in 0..3usize {
                        if idx > 0 {
                            parts_json.push(',');
                        }
                        let (prov_id, model_id) = if !store.provider_pool.is_empty() {
                            let p = &store.provider_pool[idx % store.provider_pool.len()];
                            let m = p.models.get(idx / store.provider_pool.len()).or_else(|| p.models.first()).map(String::as_str).unwrap_or(store.provider_model.active_model.as_str());
                            (p.id.as_str(), m)
                        } else {
                            (store.provider_model.active_provider.as_str(), store.provider_model.active_model.as_str())
                        };
                        parts_json.push_str(&format!("{{\"id\":\"agent-{}\",\"name\":\"成员 {}\",\"providerId\":{},\"model\":{}}}", idx + 1, idx + 1, q(prov_id), q(model_id)));
                    }
                    parts_json.push(']');
                    let title_field = if title.is_empty() { "null".to_string() } else { q(title) };
                    push_op_json(store, "op:design.create", "design", "new", "create", &format!("\"projectId\":{},\"title\":{title_field},\"goal\":{},\"roundBudget\":6,\"autoStart\":true,\"participants\":{parts_json}", q(&pid), q(goal)));
                }
            }
        }
        ("design", "continue") | ("design", "interject") => {
            let text = arg1.trim();
            let (real_op, extra) = if op == "interject" && !text.is_empty() {
                ("interject", format!("\"content\":{}", q(text)))
            } else {
                ("continue", format!("\"extraRounds\":3,\"guidance\":{}", q(text)))
            };
            notify_push_op(store, format!("已向设计群聊 `{target_id}` 注入指导并推进"), &format!("op:design.{real_op}"), "design", target_id, real_op, &extra);
        }
        ("design", "stop") | ("design", "finalize") | ("design", "delete") => {
            notify_push_op(store, format!("已对设计会话 `{target_id}` 执行 `{op}`"), &format!("op:design.{op}"), "design", target_id, op, "");
        }
        ("design", "deliver_bug") => {
            let kind = if arg1.is_empty() { "feature" } else { arg1 };
            notify_push_op(store, format!("已将定稿设计 `{target_id}` 转化为 `{kind}` 需求单"), "op:design.deliver_bug", "design", target_id, "deliver_bug", &format!("\"kind\":{}", q(kind)));
        }
        ("provider_ui", "set_tab") => {
            store.provider_ui_tab = if target_id == "pool" {
                "pool".to_string()
            } else {
                "routing".to_string()
            };
            store.provider_ui_open_cell = None;
        }
        ("provider_ui", "set_scope") => {
            let next = target_id.trim();
            store.provider_ui_scope = if next.is_empty() {
                "global".to_string()
            } else {
                next.to_string()
            };
            store.provider_ui_open_cell = None;
        }
        ("provider_ui", "toggle_more_roles") => {
            store.provider_ui_show_more_roles = !store.provider_ui_show_more_roles;
        }
        ("provider_ui", "toggle_advanced") => {
            store.provider_ui_show_advanced = !store.provider_ui_show_advanced;
        }
        ("provider_ui", "open_cell") => {
            let kind = target_id.trim().to_string();
            let key = arg1.trim().to_string();
            let same = store
                .provider_ui_open_cell
                .as_ref()
                .is_some_and(|(k, v)| *k == kind && *v == key);
            if same {
                store.provider_ui_open_cell = None;
            } else {
                store.provider_ui_open_cell = Some((kind, key));
                let init_prov = arg2.trim();
                if !init_prov.is_empty() {
                    store.provider_ui_picker_provider = init_prov.to_string();
                } else if store.provider_ui_picker_provider.is_empty() {
                    store.provider_ui_picker_provider = store
                        .provider_pool
                        .iter()
                        .find(|p| p.enabled)
                        .map(|p| p.id.clone())
                        .unwrap_or_default();
                }
                store.provider_ui_show_advanced = false;
            }
        }
        ("provider_ui", "close_cell") => {
            store.provider_ui_open_cell = None;
        }
        ("provider_ui", "select_picker_provider") => {
            store.provider_ui_picker_provider = target_id.trim().to_string();
        }
        ("provider", "set_session_model") => {
            let pid = target_id.trim();
            let model = arg1.trim();
            if pid.is_empty() {
                match store.resolve_active_provider_scope() {
                    crate::store::UiV2ProviderScope::Project => {
                        let proj_id = store.active_project_id.clone();
                        store.project_provider_overrides.remove(&proj_id);
                        store.sync_active_provider_model_from_scope();
                        store.remote_flags.status_notice = Some(format!("已恢复项目 `{proj_id}` 跟随全局默认"));
                        if store.live_sync_enabled {
                            on_project_override_cleared(store, &proj_id);
                        }
                    }
                    crate::store::UiV2ProviderScope::Ceo => {
                        store.role_routing.remove("ceo");
                        store.sync_active_provider_model_from_scope();
                        let sub_json = serialize_role_routing_map(&store.role_routing);
                        let extra = format!("\"routingScope\":\"ceo\",\"subagentDefaults\":{sub_json}");
                        notify_push_op(store, "已恢复 CEO 跟随全局默认", "op:provider.set_defaults", "provider", "defaults", "set_defaults", &extra);
                    }
                    crate::store::UiV2ProviderScope::Global => {}
                }
            } else {
                let effective_model = if !model.is_empty() {
                    model.to_string()
                } else {
                    store
                        .provider_pool
                        .iter()
                        .find(|p| p.id == pid)
                        .and_then(|p| p.models.first().cloned())
                        .unwrap_or_default()
                };
                match store.resolve_active_provider_scope() {
                    crate::store::UiV2ProviderScope::Project => {
                        let ov = store
                            .project_provider_overrides
                            .entry(store.active_project_id.clone())
                            .or_default();
                        ov.default_provider = pid.to_string();
                        ov.default_model = effective_model.clone();
                    }
                    crate::store::UiV2ProviderScope::Ceo => {
                        let slot = store.role_routing.entry("ceo".to_string()).or_default();
                        slot.provider = pid.to_string();
                        slot.model = effective_model.clone();
                    }
                    crate::store::UiV2ProviderScope::Global => {
                        store.default_provider_id = pid.to_string();
                        store.default_model_id = effective_model.clone();
                    }
                }
                store.provider_model.active_provider = store
                    .provider_pool
                    .iter()
                    .find(|p| p.id == pid)
                    .map(|p| p.label.clone())
                    .unwrap_or_else(|| pid.to_string());
                if !effective_model.is_empty() {
                    store.provider_model.active_model = effective_model.clone();
                }
                store.provider_ui_picker_provider = pid.to_string();
                store.remote_flags.status_notice = Some(format!(
                    "已切换至 {pid}{}",
                    if effective_model.is_empty() { String::new() } else { format!(" / {effective_model}") }
                ));
                on_session_provider_changed(store, pid, &effective_model);
            }
        }
        ("provider", "set_scoped_route") => {
            let scope = if target_id.trim().is_empty() { "global" } else { target_id.trim() };
            let role = arg1.trim();
            let field_kind = arg2.trim();
            let val = arg3.trim();
            let is_project_scope = scope != "global" && scope != "ceo";
            let is_ceo_scope = scope == "ceo";
            let apply_field = |slot: &mut RoleRoutingSlot| match field_kind {
                "model" => {
                    let mut parts = val.splitn(2, '|');
                    slot.provider = parts.next().unwrap_or("").trim().to_string();
                    slot.model = parts.next().unwrap_or("").trim().to_string();
                }
                "effort" => {
                    slot.effort = val.to_string();
                }
                "fallback" => {
                    if val == "disabled" {
                        slot.failover_strategy = "disabled".to_string();
                        slot.fallback_provider.clear();
                        slot.fallback_model.clear();
                    } else if val == "none" || val.is_empty() {
                        slot.failover_strategy.clear();
                        slot.fallback_provider.clear();
                        slot.fallback_model.clear();
                    } else {
                        let mut parts = val.splitn(2, '|');
                        let fb_p = parts.next().unwrap_or("").trim();
                        let fb_m = parts.next().unwrap_or("").trim();
                        slot.failover_strategy = if fb_p.is_empty() { String::new() } else { "on_failure".to_string() };
                        slot.fallback_provider = fb_p.to_string();
                        slot.fallback_model = fb_m.to_string();
                    }
                }
                _ => {}
            };

            let extra = if is_project_scope {
                let ov = store
                    .project_provider_overrides
                    .entry(scope.to_string())
                    .or_default();
                if role == "default" {
                    let mut parts = val.splitn(2, '|');
                    ov.default_provider = parts.next().unwrap_or("").trim().to_string();
                    ov.default_model = parts.next().unwrap_or("").trim().to_string();
                } else if !role.is_empty() {
                    let slot = ov.subagent_defaults.entry(role.to_string()).or_default();
                    apply_field(slot);
                }
                let sub_json = serialize_role_routing_map(&ov.subagent_defaults);
                let mut s = format!("\"projectId\":{},\"subagentDefaults\":{sub_json}", q(scope));
                if !ov.default_provider.is_empty() {
                    s.push_str(&format!(",\"defaultProvider\":{}", q(&ov.default_provider)));
                }
                if !ov.default_model.is_empty() {
                    s.push_str(&format!(",\"defaultModel\":{}", q(&ov.default_model)));
                }
                s
            } else if is_ceo_scope {
                let slot = store.role_routing.entry("ceo".to_string()).or_default();
                apply_field(slot);
                let sub_json = serialize_role_routing_map(&store.role_routing);
                let mut s = format!("\"routingScope\":\"ceo\",\"subagentDefaults\":{sub_json}");
                if !store.default_provider_id.is_empty() {
                    s.push_str(&format!(",\"defaultProvider\":{}", q(&store.default_provider_id)));
                }
                if !store.default_model_id.is_empty() {
                    s.push_str(&format!(",\"defaultModel\":{}", q(&store.default_model_id)));
                }
                s
            } else {
                if role == "default" {
                    let mut parts = val.splitn(2, '|');
                    store.default_provider_id = parts.next().unwrap_or("").trim().to_string();
                    store.default_model_id = parts.next().unwrap_or("").trim().to_string();
                } else if !role.is_empty() {
                    let slot = store.role_routing.entry(role.to_string()).or_default();
                    apply_field(slot);
                }
                let sub_json = serialize_role_routing_map(&store.role_routing);
                let mut s = format!("\"subagentDefaults\":{sub_json}");
                if !store.default_provider_id.is_empty() {
                    s.push_str(&format!(",\"defaultProvider\":{}", q(&store.default_provider_id)));
                }
                if !store.default_model_id.is_empty() {
                    s.push_str(&format!(",\"defaultModel\":{}", q(&store.default_model_id)));
                }
                s
            };
            store.provider_ui_open_cell = None;
            store.sync_active_provider_model_from_scope();
            notify_push_op(
                store,
                format!("已自动保存 {scope} · {role}"),
                "op:provider.set_defaults",
                "provider",
                "defaults",
                "set_defaults",
                &extra,
            );
        }
        ("provider", "set_defaults") => {
            let (pid, model) = (target_id.trim(), arg1.trim());
            store.default_provider_id = pid.to_string();
            if let Some(p) = store.provider_pool.iter().find(|x| x.id == pid) {
                store.provider_model.active_provider = p.label.clone();
                if !model.is_empty() {
                    store.provider_model.active_model = model.to_string();
                    store.default_model_id = model.to_string();
                } else if let Some(m) = p.models.first() {
                    store.provider_model.active_model = m.clone();
                    store.default_model_id = m.clone();
                }
            } else if !pid.is_empty() {
                store.provider_model.active_provider = pid.to_string();
                if !model.is_empty() {
                    store.provider_model.active_model = model.to_string();
                    store.default_model_id = model.to_string();
                }
            }
            let eff_m = if !model.is_empty() {
                model.to_string()
            } else if store.provider_model.active_model == "加载中..." {
                String::new()
            } else {
                store.provider_model.active_model.clone()
            };
            store.remote_flags.status_notice = Some(if eff_m.is_empty() {
                format!("已切换全局默认路由至 `{pid}`")
            } else {
                format!("已切换全局默认路由至 `{pid}` ({eff_m})")
            });
            on_provider_defaults_changed(store, pid, &eff_m);
        }
        ("provider", "upsert") => {
            if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(arg1.trim()) {
                let resolved_id = map.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| target_id.trim().to_string());
                if !resolved_id.is_empty() {
                    map.remove("op");
                    map.insert("id".to_string(), Value::String(resolved_id.clone()));
                    if !map.contains_key("maxTokens") {
                        map.insert("maxTokens".to_string(), Value::Number(32768u64.into()));
                    }
                    if !map.contains_key("enabled") {
                        map.insert("enabled".to_string(), Value::Bool(true));
                    }
                    let mut extra = String::with_capacity(256);
                    for (idx, (k, v)) in map.iter().enumerate() {
                        if idx > 0 {
                            extra.push(',');
                        }
                        extra.push_str(&q(k));
                        extra.push(':');
                        write_json_value_no_float(v, &mut extra);
                    }
                    notify_push_op(store, format!("正在保存 Provider `{resolved_id}` 配置..."), "op:provider.upsert", "provider", &resolved_id, "upsert", &extra);
                }
            }
        }
        ("provider", "delete") => {
            let pid = target_id.trim();
            if !pid.is_empty() {
                store.provider_pool.retain(|p| p.id != pid);
                notify_push_op(store, format!("已从 Provider 池移除 `{pid}`"), "op:provider.delete", "provider", pid, "delete", &format!("\"id\":{}", q(pid)));
            }
        }
        ("provider", "discover_models") => {
            let pid = target_id.trim();
            if !pid.is_empty() {
                let kind = resolve_provider_kind(store, pid, arg1);
                notify_push_op(store, format!("正在拉取并保存 `{pid}` 的模型列表..."), "op:provider.discover_models", "provider", "pool", "discover_models", &format!("\"id\":{},\"kind\":{},\"persist\":true", q(pid), q(&kind)));
            }
        }
        ("provider", "probe") => {
            let pid = target_id.trim();
            if !pid.is_empty() {
                let kind = resolve_provider_kind(store, pid, arg1);
                let model_extra = if !arg2.trim().is_empty() { format!(",\"model\":{}", q(arg2.trim())) } else { String::new() };
                notify_push_op(store, format!("正在对 Provider `{pid}` 执行单点探针校验..."), "op:provider.probe", "provider", "pool", "probe", &format!("\"id\":{},\"kind\":{}{model_extra}", q(pid), q(&kind)));
            }
        }
        ("provider", "oauth_start") | ("provider", "oauth_import_local") | ("provider", "oauth_disconnect") => {
            let pid = if target_id.trim().is_empty() { "codex-main" } else { target_id.trim() };
            notify_push_op(store, format!("正在对 `{pid}` 执行 `{op}`..."), &format!("op:provider.{op}"), "provider", pid, op, &format!("\"providerId\":{}", q(pid)));
        }
        ("provider", "set_role_route") => {
            let (role, prov, model) = (target_id.trim(), arg1.trim(), arg2.trim());
            let failover = if arg3.trim() == "disabled" { "disabled" } else { "on_failure" };
            if !role.is_empty() && !prov.is_empty() {
                let is_proj_override = store.provider_model.project_override_enabled && !store.active_project_id.is_empty() && store.active_project_id != "global";
                let slot = RoleRoutingSlot {
                    provider: prov.to_string(),
                    model: model.to_string(),
                    effort: String::new(),
                    failover_strategy: failover.to_string(),
                    fallback_provider: String::new(),
                    fallback_model: String::new(),
                };
                let extra = if is_proj_override {
                    let entry = store
                        .project_provider_overrides
                        .entry(store.active_project_id.clone())
                        .or_default();
                    entry.subagent_defaults.insert(role.to_string(), slot);
                    let sub_json = serialize_role_routing_map(&entry.subagent_defaults);
                    let mut s = format!(
                        "\"subagentDefaults\":{sub_json},\"projectId\":{}",
                        q(&store.active_project_id)
                    );
                    if !entry.default_provider.is_empty() {
                        s.push_str(&format!(",\"defaultProvider\":{}", q(&entry.default_provider)));
                    }
                    if !entry.default_model.is_empty() {
                        s.push_str(&format!(",\"defaultModel\":{}", q(&entry.default_model)));
                    }
                    s
                } else {
                    store.role_routing.insert(role.to_string(), slot);
                    let sub_json = serialize_role_routing_map(&store.role_routing);
                    let mut s = format!("\"subagentDefaults\":{sub_json}");
                    if !store.default_provider_id.is_empty() {
                        s.push_str(&format!(",\"defaultProvider\":{}", q(&store.default_provider_id)));
                    }
                    if !store.default_model_id.is_empty() {
                        s.push_str(&format!(",\"defaultModel\":{}", q(&store.default_model_id)));
                    }
                    s
                };
                let notice = format!(
                    "已更新角色 `{role}` 路由：{prov} / {} ({})",
                    if model.is_empty() { "默认模型" } else { model },
                    if failover == "disabled" { "禁止回退" } else { "故障回退" }
                );
                notify_push_op(store, notice, "op:provider.set_defaults", "provider", "defaults", "set_defaults", &extra);
            }
        }
        ("provider", "clear_project_override") => {
            let pid = if target_id.trim().is_empty() { store.active_project_id.clone() } else { target_id.trim().to_string() };
            store.project_provider_overrides.remove(&pid);
            store.sync_active_provider_model_from_scope();
            store.remote_flags.status_notice = Some(format!("已清除项目 `{pid}` 的独立模型覆盖，恢复跟随全局路由"));
            if !pid.is_empty() && store.live_sync_enabled {
                let prefix = format!("{pid}:");
                let ak = if store.active_agent_key.starts_with(&prefix) {
                    store.active_agent_key.clone()
                } else {
                    format!("{pid}:explicit")
                };
                push_op_json(
                    store,
                    "op:provider.set_defaults",
                    "provider",
                    "defaults",
                    "set_defaults",
                    &format!(
                        "\"projectId\":{},\"clearProjectOverride\":true,\"syncOpenSessionAgentKey\":{}",
                        q(&pid),
                        q(&ak)
                    ),
                );
            }
        }
        ("provider", "health_probe") => {
            notify_push_op(store, "已向守护进程发起全部 Provider 实时探活...", "op:provider.health_probe", "provider", "all", "health_probe", "");
        }
        ("qqbot", "pair_code") => {
            notify_push_op(store, "正在生成 QQ Bot 一次性绑定配对码...", "op:qqbot.pair_code", "qqbot", "global", "pair_code", "");
        }
        ("vault", "save") => {
            let (dk, user, pw) = (target_id.trim(), arg1.trim(), arg2);
            let kind = if arg3.is_empty() { "login" } else { arg3 };
            if !dk.is_empty() && !pw.is_empty() {
                let mut extra = format!("\"label\":{}", q(dk));
                if !user.is_empty() {
                    extra.push_str(&format!(",\"username\":{}", q(user)));
                }
                if kind == "sudo" || kind == "login" {
                    extra.push_str(&format!(",\"sudoPassword\":{}", q(pw)));
                }
                if kind == "ssh" || kind == "login" {
                    extra.push_str(&format!(",\"sshPassword\":{}", q(pw)));
                }
                notify_push_op(store, format!("已加密保存 `{dk}` 凭证至本机 0600 密码保险箱"), "op:vault.save", "vault", dk, "save", &extra);
            }
        }
        ("vault", "delete") => {
            store.vault_entries.retain(|v| v.device_key != target_id);
            notify_push_op(store, format!("已从本机保险箱删除 `{target_id}` 凭证"), "op:vault.delete", "vault", target_id, "delete", "");
        }
        ("browser", "open") => {
            let raw_url = arg1.trim();
            let target_url = if raw_url.is_empty() { "about:blank" } else { raw_url };
            let sid = if store.browser_state.session_id.is_empty() { "ui-v2-live".to_string() } else { store.browser_state.session_id.clone() };
            store.browser_state.session_id = sid.clone();
            store.browser_state.url = target_url.to_string();
            store.remote_flags.status_notice = Some(format!("正在浏览器视口会话 `{sid}` 打开 `{target_url}`..."));
            if store.live_sync_enabled {
                let body = format!("{{\"device\":{},\"requestId\":\"ui-v2-open\",\"sessionId\":{},\"op\":\"open\",\"url\":{}}}", q(&store.browser_state.device), q(&sid), q(target_url));
                push_post_raw(store, "browser_op", "api/browser/op", "browser.open", body);
            }
        }
        ("browser", "close") => {
            let sid = store.browser_state.session_id.clone();
            if !sid.is_empty() && store.live_sync_enabled {
                let body = format!("{{\"device\":{},\"requestId\":\"ui-v2-close\",\"sessionId\":{},\"op\":\"close\"}}", q(&store.browser_state.device), q(&sid));
                push_post_raw(store, "browser_op", "api/browser/op", "browser.close", body);
            }
            store.browser_state.session_id.clear();
            store.browser_state.frame_data_url = None;
        }
        ("browser", "takeover") => {
            let is_human = store.browser_state.control_mode == "human_control";
            let action = if is_human { "release_to_agent" } else { "request_takeover" };
            store.browser_state.control_mode = if is_human { "agent_active".to_string() } else { "human_control".to_string() };
            if !store.browser_state.session_id.is_empty() && store.live_sync_enabled {
                let body = format!("{{\"device\":{},\"action\":{},\"sessionId\":{},\"streamTargetId\":\"\",\"leaseRevision\":{}}}", q(&store.browser_state.device), q(action), q(&store.browser_state.session_id), store.browser_state.lease_revision);
                push_post_raw(store, "browser_takeover", "api/browser/takeover-intent", "browser.takeover", body);
            }
        }
        ("browser", "frame") => {
            if store.live_sync_enabled {
                push_get_effect(store, "browser_nodes", "api/browser/nodes");
                queue_browser_frame_refresh(store);
            }
        }
        ("browser", "click")
            if store.browser_state.control_mode == "human_control"
                && !store.browser_state.session_id.is_empty()
                && store.live_sync_enabled =>
        {
            let (x, y) = (arg1.parse::<u32>().unwrap_or(0), arg2.parse::<u32>().unwrap_or(0));
            let body = format!("{{\"device\":{},\"sessionId\":{},\"event\":{{\"kind\":\"click\",\"x\":{x},\"y\":{y},\"button\":\"left\",\"clickCount\":1}}}}", q(&store.browser_state.device), q(&store.browser_state.session_id));
            push_post_raw(store, "browser_input", "api/browser/input", "browser.input", body);
        }
        _ => {}
    }
}
