use super::*;

pub fn on_prompt_submitted(
    store: &mut UiV2AppStore,
    prompt_body: &str,
    target_ref: Option<&TargetTaskRef>,
    images: &[(String, String)],
    submit_mode: &str,
) {
    if !store.live_sync_enabled {
        return;
    }
    if images.is_empty() {
        if let Some(tref) = target_ref.filter(|r| r.mode == "instruct") {
            let is_live = store
                .sse_store
                .get_task(&tref.task_id)
                .is_some_and(|t| t.status.is_live());
            if is_live {
                let enc_tid = urlencode_component(&tref.task_id);
                let steer_json = format!("{{\"directive\":{}}}", q(prompt_body));
                push_post_raw(
                    store,
                    "chat_send",
                    &format!("api/tasks/{enc_tid}/steer"),
                    "task.steer",
                    steer_json,
                );
                return;
            }
        }
    }

    let ak = store.active_agent_key.clone();
    let mut body = String::with_capacity(prompt_body.len() + 224);
    body.push_str("{\"agentKey\":");
    body.push_str(&q(&ak));
    if !store.active_session_id.trim().is_empty() {
        body.push_str(",\"sessionId\":");
        body.push_str(&q(store.active_session_id.trim()));
    }
    if let Some(tref) = target_ref {
        body.push_str(",\"taskId\":");
        body.push_str(&q(&tref.task_id));
    }
    let mode_val = if submit_mode == "queue" { "queue" } else { "steer" };
    body.push_str(",\"mode\":");
    body.push_str(&q(mode_val));
    body.push_str(",\"input\":");
    body.push_str(&q(prompt_body));
    if !store.selected_mcp_servers.is_empty() && !prompt_body.trim_start().starts_with('/') {
        let mut sorted_mcp = store.selected_mcp_servers.clone();
        sorted_mcp.sort();
        sorted_mcp.dedup();
        body.push_str(",\"selectedMcpServers\":[");
        for (i, srv) in sorted_mcp.iter().enumerate() {
            if i > 0 {
                body.push(',');
            }
            body.push_str(&q(srv));
        }
        body.push(']');
    }
    if !images.is_empty() {
        body.push_str(",\"images\":[");
        for (i, (mt, raw_data)) in images.iter().enumerate() {
            if i > 0 {
                body.push(',');
            }
            let clean_mt = if mt.trim().is_empty() {
                "image/png"
            } else {
                mt.trim()
            };
            let trimmed = raw_data.trim();
            let data_url = if trimmed.starts_with("data:") {
                trimmed.to_string()
            } else {
                format!("data:{clean_mt};base64,{trimmed}")
            };
            body.push_str("{\"mimeType\":");
            body.push_str(&q(clean_mt));
            body.push_str(",\"dataUrl\":");
            body.push_str(&q(&data_url));
            body.push('}');
        }
        body.push(']');
    }
    body.push('}');
    push_post_raw(store, "chat_send", "api/chat", "chat.send", body);
}

pub fn on_chat_session_selected(store: &mut UiV2AppStore, agent_key: &str, session_id: &str) {
    if !store.live_sync_enabled {
        return;
    }
    push_op_json(
        store,
        &format!("op:agent.session_select:{agent_key}"),
        "agent",
        agent_key,
        "session_select",
        &format!("\"sessionId\":{}", q(session_id)),
    );
    queue_session_hydration(store, agent_key);
}

pub fn on_chat_session_created(store: &mut UiV2AppStore, agent_key: &str, kind: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let clean_kind = if kind.trim().is_empty() {
        if store.is_ceo_agent_key(agent_key) { "sub" } else { "new" }
    } else {
        kind.trim()
    };
    push_op_json(
        store,
        &format!("op:agent.session_create:{agent_key}"),
        "agent",
        agent_key,
        "session_create",
        &format!("\"kind\":{}", q(clean_kind)),
    );
}

pub fn on_chat_session_archived(store: &mut UiV2AppStore, agent_key: &str, session_id: &str) {
    if !store.live_sync_enabled {
        return;
    }
    push_op_json(
        store,
        &format!("op:agent.session_archive:{agent_key}"),
        "agent",
        agent_key,
        "session_archive",
        &format!("\"sessionId\":{}", q(session_id)),
    );
}

pub fn on_turbo_toggled(store: &mut UiV2AppStore) {
    let mode = if store.provider_model.turbo_enabled {
        "turbo"
    } else {
        "re-auto"
    };
    store.remote_flags.status_notice = Some(format!("执行沙箱模式已切换为 `{mode}`"));
    if !store.live_sync_enabled {
        return;
    }
    push_op_json(
        store,
        "op:runtime.set_mode",
        "runtime",
        "global",
        "set_mode",
        &format!("\"mode\":{}", q(mode)),
    );
}

pub fn on_merge_or_steer_queue(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    if store.queued_prompt_items.len() >= 2 {
        let ak = store.active_agent_key.clone();
        let mut ids_json = String::from("[");
        for (i, item) in store.queued_prompt_items.iter().enumerate() {
            if i > 0 {
                ids_json.push(',');
            }
            ids_json.push_str(&q(&item.id));
        }
        ids_json.push(']');
        let count = store.queued_prompt_items.len();
        push_op_json(
            store,
            "op:chat_queue.merge",
            "chat_queue",
            &ak,
            "merge",
            &format!("\"agentKey\":{},\"ids\":{ids_json}", q(&ak)),
        );
        store.remote_flags.status_notice =
            Some(format!("已将 {count} 条排队指令通过 chat_queue.merge 合并"));
    } else if let Some(first) = store.queued_prompt_items.first() {
        let item_id = first.id.clone();
        push_op_json(
            store,
            "op:chat_queue.steer",
            "chat_queue",
            &item_id,
            "steer",
            "",
        );
        store.remote_flags.status_notice =
            Some(format!("已将排队指令 `{item_id}` 立即注入当前运行轮次"));
    }
}

pub fn on_turn_rerun(store: &mut UiV2AppStore, seq: u64, prompt: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let ak = store.active_agent_key.clone();
    push_op_json(
        store,
        &format!("op:agent.session_rerun:{ak}"),
        "agent",
        &ak,
        "session_rerun",
        &format!("\"seq\":{seq},\"input\":{}", q(prompt)),
    );
}

pub fn on_ask_user_resolved(store: &mut UiV2AppStore, turn_id: &str, chosen_option: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let task_id = turn_id.strip_prefix("task-").unwrap_or(turn_id);
    push_op_json(
        store,
        &format!("op:task.approve:{task_id}"),
        "task",
        task_id,
        "approve",
        &format!(
            "\"decision\":\"approve\",\"actor\":\"human\",\"note\":{}",
            q(chosen_option)
        ),
    );
}

pub fn on_task_op_dispatched(store: &mut UiV2AppStore, task_id: &str, op: &str) {
    if !store.live_sync_enabled {
        return;
    }
    match op {
        "accept_close" => {
            push_op_json(
                store,
                &format!("op:task.close:{task_id}"),
                "task",
                task_id,
                "close",
                "\"actor\":\"user\",\"note\":\"UI V2 验收关闭\"",
            );
        }
        "stop" => {
            push_op_json(
                store,
                &format!("op:task.stop:{task_id}"),
                "task",
                task_id,
                "stop",
                "\"reason\":\"stopped from UI V2\"",
            );
        }
        "resume" | "reopen" | "archive" | "unarchive" | "remove" | "audit" => {
            push_op_json(
                store,
                &format!("op:task.{op}:{task_id}"),
                "task",
                task_id,
                op,
                "",
            );
            store.remote_flags.status_notice =
                Some(format!("已对任务 `{task_id}` 执行 `{op}`"));
        }
        "inspect_stall" => {
            push_op_json(
                store,
                &format!("op:task.inspect_stall:{task_id}"),
                "task",
                task_id,
                "inspect_stall",
                "\"target\":\"superior\"",
            );
            store.remote_flags.status_notice =
                Some(format!("已发起任务 `{task_id}` 停滞诊断"));
        }
        "approve" | "reject" => {
            push_op_json(
                store,
                &format!("op:task.approve:{task_id}"),
                "task",
                task_id,
                "approve",
                &format!("\"decision\":{},\"actor\":\"human\"", q(op)),
            );
        }
        _ => {}
    }
}

pub fn on_workspace_created(store: &mut UiV2AppStore, name: &str, cwd: &str) {
    if !store.live_sync_enabled {
        return;
    }
    push_op_json(
        store,
        "op:workspace.create",
        "workspace",
        "new",
        "create",
        &format!("\"name\":{},\"cwd\":{}", q(name), q(cwd)),
    );
}

pub fn on_allowed_path_added(store: &mut UiV2AppStore, path: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let ak = store.active_agent_key.clone();
    push_op_json(
        store,
        "op:agent.add_path",
        "agent",
        &ak,
        "add_path",
        &format!("\"path\":{}", q(path)),
    );
}

pub fn on_provider_defaults_changed(store: &mut UiV2AppStore, provider_id: &str, model: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let mut extra = format!("\"defaultProvider\":{}", q(provider_id));
    let clean_m = model.trim();
    if !clean_m.is_empty() && clean_m != "加载中..." {
        extra.push_str(&format!(",\"defaultModel\":{}", q(clean_m)));
    }
    if store.provider_model.project_override_enabled
        && !store.active_project_id.is_empty()
        && store.active_project_id != "global"
    {
        extra.push_str(&format!(",\"projectId\":{}", q(&store.active_project_id)));
    }
    push_op_json(
        store,
        "op:provider.set_defaults",
        "provider",
        "defaults",
        "set_defaults",
        &extra,
    );
}

pub fn on_session_provider_changed(store: &mut UiV2AppStore, provider_id: &str, model: &str) {
    if !store.live_sync_enabled {
        return;
    }
    let mut extra = format!("\"defaultProvider\":{}", q(provider_id));
    let clean_m = model.trim();
    if !clean_m.is_empty() && clean_m != "加载中..." {
        extra.push_str(&format!(",\"defaultModel\":{}", q(clean_m)));
    }
    match store.resolve_active_provider_scope() {
        crate::store::UiV2ProviderScope::Project => {
            let pid = store.active_project_id.clone();
            let ak = if store.active_agent_key.trim().is_empty() {
                format!("{pid}:explicit")
            } else {
                store.active_agent_key.clone()
            };
            let sub_json = store
                .project_provider_overrides
                .get(&pid)
                .map(|ov| super::generic_ops::serialize_role_routing_map(&ov.subagent_defaults))
                .unwrap_or_else(|| "{}".to_string());
            extra.push_str(&format!(
                ",\"projectId\":{},\"subagentDefaults\":{},\"syncOpenSessionAgentKey\":{}",
                q(&pid),
                sub_json,
                q(&ak)
            ));
        }
        crate::store::UiV2ProviderScope::Ceo => {
            let ak = if store.active_agent_key.trim().is_empty() {
                store.ceo_agent_key.clone()
            } else {
                store.active_agent_key.clone()
            };
            extra.push_str(&format!(
                ",\"routingScope\":\"ceo\",\"syncOpenSessionAgentKey\":{}",
                q(&ak)
            ));
        }
        crate::store::UiV2ProviderScope::Global => {}
    }
    push_op_json(
        store,
        "op:provider.set_defaults",
        "provider",
        "defaults",
        "set_defaults",
        &extra,
    );
}

pub fn on_project_override_cleared(store: &mut UiV2AppStore, project_id: &str) {
    if !store.live_sync_enabled || project_id.trim().is_empty() {
        return;
    }
    let ak = if store.active_agent_key.trim().is_empty() {
        format!("{}:explicit", project_id.trim())
    } else {
        store.active_agent_key.clone()
    };
    push_op_json(
        store,
        "op:provider.set_defaults",
        "provider",
        "defaults",
        "set_defaults",
        &format!(
            "\"projectId\":{},\"clearProjectOverride\":true,\"syncOpenSessionAgentKey\":{}",
            q(project_id.trim()),
            q(&ak)
        ),
    );
}

pub fn on_triage_submitted(
    store: &mut UiV2AppStore,
    domain: &str,
    picked_ids: &[String],
    approve: bool,
) {
    if !store.live_sync_enabled || picked_ids.is_empty() {
        return;
    }
    match domain {
        "approvals" => {
            let decision = if approve { "approve" } else { "reject" };
            let mut items_json = String::from("\"actor\":\"human\",\"items\":[");
            for (i, id) in picked_ids.iter().enumerate() {
                if i > 0 {
                    items_json.push(',');
                }
                items_json.push_str(&format!(
                    "{{\"taskId\":{},\"decision\":{}}}",
                    q(id),
                    q(decision)
                ));
            }
            items_json.push(']');
            push_op_json(
                store,
                "op:approval_inbox.resolve",
                "approval_inbox",
                "batch",
                "resolve",
                &items_json,
            );
        }
        "bugs" if approve => {
            let mut ids_json = String::from("\"actor\":\"human\",\"bugIds\":[");
            for (i, id) in picked_ids.iter().enumerate() {
                if i > 0 {
                    ids_json.push(',');
                }
                ids_json.push_str(&q(id));
            }
            ids_json.push(']');
            push_op_json(
                store,
                "op:bug.dispatch_batch",
                "bug",
                "batch",
                "dispatch_batch",
                &ids_json,
            );
        }
        "memory" => {
            let op_name = if approve { "approve" } else { "remove" };
            for id in picked_ids {
                push_op_json(
                    store,
                    &format!("op:memory.{op_name}:{id}"),
                    "memory",
                    id,
                    op_name,
                    "",
                );
            }
        }
        _ => {}
    }
}

pub fn on_global_pause_toggled(store: &mut UiV2AppStore) {
    if !store.live_sync_enabled {
        return;
    }
    if store.remote_flags.global_paused {
        push_op_json(
            store,
            "op:runtime.stop_all",
            "runtime",
            "global",
            "stop_all",
            "\"reason\":\"UI V2 emergency pause\"",
        );
    } else {
        push_op_json(
            store,
            "op:runtime.resume_all",
            "runtime",
            "global",
            "resume_all",
            "",
        );
    }
}

pub fn on_remote_flag_toggled(store: &mut UiV2AppStore, flag: &str) {
    if !store.live_sync_enabled {
        return;
    }
    match flag {
        "sandbox_fence" => {
            let body = serialize_safety_guard_body(store);
            push_put_raw(
                store,
                "put:safety_guard",
                "api/safety-guard",
                "system.safety_guard.put",
                body,
            );
        }
        "low_power" => {
            let en = if store.remote_flags.low_power_mode {
                "true"
            } else {
                "false"
            };
            push_op_json(
                store,
                "op:system.set_power_mode",
                "system",
                "local",
                "set_power_mode",
                &format!("\"enabled\":{en}"),
            );
        }
        "apply_ota" => {
            let rel_opt = store
                .remote_flags
                .ota_staged_release_id
                .clone()
                .or_else(|| store.remote_flags.ota_staged_version.clone());
            if let Some(rel_id) = rel_opt {
                push_op_json(
                    store,
                    "op:daemon.apply_update_restart",
                    "daemon",
                    "local",
                    "apply_update_restart",
                    &format!("\"expectedReleaseId\":{}", q(&rel_id)),
                );
            } else {
                store.remote_flags.status_notice =
                    Some("当前没有待切换的已校验热更新包".to_string());
            }
        }
        "qq_gateway" => {
            let op = if store.remote_flags.qq_gateway_on {
                "gateway_start"
            } else {
                "gateway_stop"
            };
            push_op_json(
                store,
                &format!("op:qqbot.{op}"),
                "qqbot",
                "global",
                op,
                "",
            );
        }
        _ => {}
    }
}

pub fn on_endpoint_switched(store: &mut UiV2AppStore) {
    let next_url = store.conn.active_url.clone();
    let sw_cmd = BridgeCommand::SwitchEndpoint {
        base_url: next_url.clone(),
    };
    if is_bridge_command_supported(&store.bootstrap, &sw_cmd) {
        store.pending_bridge_commands.push(sw_cmd);
    }
    if store.live_sync_enabled {
        store.live_base_url = next_url;
        store.sse_stream_url = Some(build_sse_events_url(&store.live_base_url));
        queue_full_hydration(store);
    }
}

pub fn ingest_http_response(
    store: &mut UiV2AppStore,
    tag: &str,
    status_code: u16,
    content_type: &str,
    body: &str,
) {
    if let Some(issue) = classify_http_response_issue(status_code, Some(content_type), body) {
        store.auth_issue = Some(issue);
        store.conn.last_probe_ok = Some(false);
        return;
    }
    if status_code >= 400 {
        if tag == "put:safety_guard" {
            store.remote_flags.sandbox_fence_on = !store.remote_flags.sandbox_fence_on;
        }
        if tag == "chat_send" {
            store.pending_submission = None;
        }
        let detail = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| str_or(&v, "error", "message").map(str::to_string));
        store.remote_flags.status_notice = Some(match detail {
            Some(msg) => format!("远端接口 `{tag}` 返回 HTTP {status_code}：{msg}"),
            None => format!("远端接口 `{tag}` 返回异常状态码 HTTP {status_code}"),
        });
        return;
    }

    store.auth_issue = None;
    store.conn.last_probe_ok = Some(true);
    store.live_hydrating = false;

    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return;
    };

    if tag == "meta" {
        hydrate_meta(store, &val);
    } else if tag == "startup_gate" {
        hydrate_startup_gate(store, &val);
    } else if tag == "workspaces" {
        hydrate_workspaces(store, &val);
    } else if tag == "providers_config" {
        hydrate_providers_config(store, &val);
    } else if tag == "mcp_servers" {
        hydrate_mcp_servers(store, &val);
    } else if tag == "mcp_candidates" {
        hydrate_mcp_candidates(store, &val);
    } else if tag.starts_with("mcp_op:") {
        if let Some(tc) = val
            .get("toolCount")
            .or_else(|| val.get("cachedToolCount"))
            .and_then(Value::as_u64)
        {
            store.remote_flags.status_notice =
                Some(format!("MCP 服务探活成功，共发现 {tc} 个可用工具"));
        }
        queue_mcp_hydration(store);
    } else if tag == "nodes" || tag == "nodes_metrics" {
        hydrate_nodes_and_metrics(store, &val);
    } else if tag == "state_snapshot" || tag == "runtime_status" || tag == "snapshot" || tag == "tasks" {
        hydrate_runtime_and_tasks(store, &val);
    } else if tag == "approvals" {
        hydrate_approvals_inbox(store, &val);
    } else if tag == "bugs" {
        hydrate_bugs_ledger(store, &val);
    } else if tag == "memory" {
        hydrate_pending_memories(store, &val);
    } else if tag == "memory_stored" {
        hydrate_stored_memories(store, &val);
    } else if tag == "ota_status" {
        hydrate_ota_status(store, &val);
    } else if tag == "safety_guard" {
        hydrate_safety_guard(store, &val);
    } else if tag == "put:safety_guard" {
        hydrate_safety_guard(store, &val);
        push_get_effect(store, "safety_guard", "api/safety-guard");
    } else if tag == "daemon_permissions" {
        hydrate_daemon_permissions(store, &val);
    } else if tag == "qqbot_status" {
        hydrate_qqbot_status(store, &val);
    } else if tag == "patrol_jobs" {
        hydrate_patrol_jobs(store, &val);
    } else if tag == "patrol_events" {
        hydrate_patrol_events(store, &val);
    } else if tag == "usage_stats" {
        hydrate_usage_stats(store, &val);
    } else if tag == "vault_list" {
        hydrate_vault_list(store, &val);
    } else if tag == "browser_nodes" {
        hydrate_browser_nodes(store, &val);
    } else if tag == "browser_frame" {
        hydrate_browser_frame(store, &val);
    } else if tag == "browser_op" || tag == "browser_takeover" || tag == "browser_input" {
        if let Some(cm) = val.get("controlMode").and_then(Value::as_str) {
            store.browser_state.control_mode = cm.to_string();
        }
        push_get_effect(store, "browser_nodes", "api/browser/nodes");
        queue_browser_frame_refresh(store);
    } else if tag == "chat_send" {
        hydrate_chat_send_ack(store, &val);
    } else if tag == "op:qqbot.pair_code" {
        if let Some(code) = str_or(&val, "pairCode", "code") {
            store.remote_flags.status_notice = Some(format!("QQ Bot 一次性配对码：{code}"));
        }
    } else if tag.starts_with("op:daemon.permission_activate") {
        push_get_effect(store, "daemon_permissions", "daemon/permissions");
        if let Some(msg) = str_or(&val, "guidance", "message") {
            store.remote_flags.status_notice = Some(msg.to_string());
        }
    } else if tag == "op:daemon.apply_update_restart" || tag == "op:daemon.restart" {
        push_get_effect(store, "ota_status", "api/daemon/update/status");
    } else if tag.starts_with("op:workspace.") || tag.starts_with("op:project.") {
        push_get_effect(store, "workspaces", "api/workspaces");
    } else if tag.starts_with("op:bug.") {
        push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
    } else if tag.starts_with("op:design.") {
        let pid = store.active_project_id.clone();
        if pid.is_empty() {
            push_get_effect(store, "design:global", "design/list");
        } else {
            let enc_pid = urlencode_component(&pid);
            push_get_effect(
                store,
                &format!("design:{pid}"),
                &format!("design/list?projectId={enc_pid}"),
            );
        }
    } else if tag.starts_with("op:vault.") {
        push_get_effect(store, "vault_list", "vault/list");
    } else if tag.starts_with("op:memory.") {
        push_get_effect(store, "memory", "api/memory/pending");
        push_get_effect(store, "memory_stored", "memory/stored");
    } else if tag.starts_with("op:patrol.") {
        push_get_effect(store, "patrol_jobs", "patrol/jobs");
        push_get_effect(store, "patrol_events", "api/patrol/events");
    } else if tag.starts_with("op:provider.") {
        if let Some(auth_url) = str_or(&val, "authorizeUrl", "verificationUri") {
            store.remote_flags.status_notice =
                Some(format!("OAuth 授权已就绪，请访问：{auth_url}"));
        } else if tag == "op:provider.discover_models" {
            if let Some(cnt) = val.get("models").and_then(Value::as_array).map(Vec::len) {
                store.remote_flags.status_notice =
                    Some(format!("已自动发现并保存 {cnt} 个模型列表"));
            }
        }
        push_get_effect(store, "providers_config", "api/providers");
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
    } else if tag.starts_with("op:chat_queue.") {
        let ak = store.active_agent_key.clone();
        let enc = urlencode_component(&ak);
        let sid_opt = (!store.active_session_id.trim().is_empty())
            .then(|| store.active_session_id.clone());
        let queue_url = match sid_opt.as_deref() {
            Some(sid) => format!("chat/queue?agentKey={enc}&sessionId={}", urlencode_component(sid)),
            None => format!("chat/queue?agentKey={enc}"),
        };
        push_get_effect(store, &format!("chat_queue:{ak}"), &queue_url);
        push_get_effect(
            store,
            &format!("chat:{ak}"),
            &chat_history_url(&ak, sid_opt.as_deref(), SESSION_INITIAL_TAIL_LIMIT),
        );
    } else if tag.starts_with("op:agent.session_create:") {
        let ak = tag.strip_prefix("op:agent.session_create:").unwrap_or(&store.active_agent_key).to_string();
        if let Some(arr) = val.get("sessions").and_then(Value::as_array) {
            store
                .sessions_by_agent
                .insert(ak.clone(), parse_session_summary_list(arr));
        }
        if let Some(sid) = str_or(&val, "sessionId", "session_id") {
            let norm_sid = ha_types::normalize_session_id(Some(sid));
            store.active_agent_key = ak.clone();
            store.active_session_id = norm_sid.clone();
            if !store.is_ceo_agent_key(&ak) {
                store.active_session_by_agent.insert(ak.clone(), norm_sid);
            }
        }
        queue_session_hydration(store, &ak);
    } else if tag.starts_with("op:agent.session_archive:") {
        let ak = tag.strip_prefix("op:agent.session_archive:").unwrap_or(&store.active_agent_key).to_string();
        let archived_sid = str_or(&val, "archivedSessionId", "sessionId").map(str::to_string);
        if let Some(next_sid) = str_or(&val, "nextSessionId", "next_session_id") {
            if store.active_agent_key == ak && archived_sid.as_deref() == Some(store.active_session_id.as_str()) {
                let norm_next = ha_types::normalize_session_id(Some(next_sid));
                store.active_session_id = norm_next.clone();
                if !store.is_ceo_agent_key(&ak) {
                    store.active_session_by_agent.insert(ak.clone(), norm_next);
                }
            }
        }
        let enc = urlencode_component(&ak);
        push_get_effect(
            store,
            &format!("agent_sessions:{ak}"),
            &format!("agent/sessions?agentKey={enc}&limit=30"),
        );
        queue_session_hydration(store, &ak);
    } else if tag == "agent_sessions" || tag.starts_with("agent_sessions:") {
        hydrate_agent_sessions_map(store, &val);
    } else if tag.starts_with("op:agent.")
        || tag.starts_with("op:ticket.")
        || tag.starts_with("op:task.")
        || tag.starts_with("op:approval_inbox.")
        || tag.starts_with("op:runtime.")
    {
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
        push_get_effect(store, "approvals", "api/approvals/inbox");
        push_get_effect(store, "startup_gate", "runtime/startup_gate");
        let ak = store.active_agent_key.clone();
        queue_session_hydration(store, &ak);
        if let Some(tid) = store.active_drill_task_id.clone() {
            on_task_drilled(store, &tid);
        }
    } else if let Some(agent_key) = tag.strip_prefix("chat_older:") {
        hydrate_chat_history(store, agent_key, &val, true);
    } else if let Some(agent_key) = tag.strip_prefix("chat:") {
        hydrate_chat_history(store, agent_key, &val, false);
    } else if let Some(agent_key) = tag.strip_prefix("agent_state:") {
        hydrate_agent_state(store, agent_key, &val);
    } else if let Some(agent_key) = tag.strip_prefix("debug_ctx:") {
        hydrate_debug_context(store, agent_key, &val);
    } else if let Some(agent_key) = tag.strip_prefix("chat_queue:") {
        hydrate_chat_queue(store, agent_key, &val);
    } else if let Some(task_id) = tag.strip_prefix("task_detail:") {
        hydrate_task_detail(store, task_id, &val);
    } else if let Some(task_id) = tag.strip_prefix("live_journal:") {
        hydrate_task_detail(store, task_id, &val);
    } else if let Some(_proj_id) = tag.strip_prefix("design:") {
        hydrate_design_list(store, &val);
    } else if let Some(raw_path) = tag.strip_prefix("fs_read:") {
        hydrate_fs_read(store, raw_path, &val);
    }
}

pub fn ingest_sse_event(
    store: &mut UiV2AppStore,
    event_name: &str,
    seq: Option<u64>,
    data_json: &str,
) {
    if !store.sse_store.admit_seq(seq) {
        return;
    }
    if let Ok(val) = serde_json::from_str::<Value>(data_json) {
        let mut inline_task_id: Option<String> = None;
        let mut inline_task_status: Option<TaskStatus> = None;
        if let Some(task_val) = val
            .get("task")
            .or_else(|| val.get("data").and_then(|d| d.get("task")))
        {
            if let Some((tid, tele)) = extract_task_live_telemetry(task_val) {
                merge_task_live_telemetry(store, tid, tele);
            }
            if let Some((tid, rt)) = extract_task_runtime_status(task_val) {
                store.task_runtime_status.insert(tid, rt);
            }
            if let Some(snap) = project_task_snapshot_value(task_val) {
                inline_task_id = Some(snap.task_id.clone());
                inline_task_status = Some(snap.status);
                store.live_tasks_hydrated = true;
                let _merged = store.sse_store.upsert_task_snapshot(None, snap);
                recompute_project_task_counts(store);
            }
        }
        let kind = val.get("kind").and_then(Value::as_str).unwrap_or(event_name);
        if kind.starts_with("intake.") {
            let d = val.get("data").unwrap_or(&val);
            if let Some(req_id) = str_or(d, "requestId", "request_id")
                .or_else(|| str_or(&val, "requestId", "request_id"))
            {
                let stage = str_or(d, "stage", "status")
                    .or_else(|| str_or(&val, "stage", "status"))
                    .unwrap_or("routing")
                    .to_string();
                let ev_ak = str_or(d, "agentKey", "agent_key")
                    .or_else(|| str_or(&val, "agentKey", "agent_key"))
                    .unwrap_or("")
                    .to_string();
                if matches!(stage.as_str(), "completed" | "failed" | "stopped") {
                    store.active_intakes.retain(|i| i.request_id != req_id);
                } else {
                    let project_id = str_or(d, "projectId", "project_id").map(str::to_string);
                    let attempt = d
                        .get("attempt")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok())
                        .unwrap_or(1);
                    let task_id = str_or(d, "taskId", "task_id").map(str::to_string);
                    let preview_text = str_or(d, "previewText", "text")
                        .or_else(|| str_or(d, "input", "directive"))
                        .unwrap_or("")
                        .chars()
                        .take(120)
                        .collect();
                    let started_at = str_or(d, "startedAt", "started_at")
                        .or_else(|| str_or(&val, "ts", "createdAt"))
                        .unwrap_or("")
                        .to_string();
                    let error = str_or(d, "error", "errorMessage").map(str::to_string);
                    if let Some(existing) = store
                        .active_intakes
                        .iter_mut()
                        .find(|i| i.request_id == req_id)
                    {
                        existing.stage = stage.clone();
                        existing.attempt = attempt;
                        if task_id.is_some() {
                            existing.task_id = task_id;
                        }
                        if error.is_some() {
                            existing.error = error;
                        }
                        if !ev_ak.is_empty() {
                            existing.agent_key = ev_ak.clone();
                        }
                    } else {
                        store.active_intakes.push(ActiveIntakeEntry {
                            request_id: req_id.to_string(),
                            agent_key: ev_ak.clone(),
                            project_id,
                            stage: stage.clone(),
                            attempt,
                            task_id,
                            preview_text,
                            started_at,
                            error,
                        });
                    }
                }
            }
        }
        if kind == "vault.credential_required" {
            let dk = val
                .get("data")
                .and_then(|d| str_or(d, "deviceKey", "machineName"))
                .unwrap_or("远端机器");
            store.remote_flags.status_notice = Some(format!(
                "机器 `{dk}` 请求 sudo/SSH 凭证，请在右上角设置 → 权限与安全围栏 → 密码保险箱录入"
            ));
        }
        if !store.live_sync_enabled {
            return;
        }
        if event_name == "snapshot" {
            push_get_effect(
                store,
                "state_snapshot",
                "api/state/snapshot?activeLimit=150",
            );
            push_get_effect(
                store,
                "runtime_status",
                "api/runtime/status?includeTasks=true&limit=150",
            );
            push_get_effect(store, "approvals", "api/approvals/inbox");
            let ak = store.active_agent_key.clone();
            let sid = store.active_session_id.clone();
            push_get_effect(
                store,
                &format!("chat:{ak}"),
                &chat_history_url(&ak, Some(&sid), SESSION_INITIAL_TAIL_LIMIT),
            );
            queue_active_session_live_journal(store);
        } else if kind.starts_with("intake.") {
            push_get_effect(
                store,
                "state_snapshot",
                "api/state/snapshot?activeLimit=150",
            );
            push_get_effect(
                store,
                "runtime_status",
                "api/runtime/status?includeTasks=true&limit=150",
            );
            let d = val.get("data").unwrap_or(&val);
            let stage = str_or(d, "stage", "status").unwrap_or("");
            let ak = store.active_agent_key.clone();
            let pending_for_ak = store
                .pending_submission
                .as_ref()
                .is_some_and(|p| p.agent_key == ak);
            if matches!(
                stage,
                "dispatching" | "executing" | "queued" | "completed" | "failed" | "stopped"
            ) || pending_for_ak
            {
                let enc = urlencode_component(&ak);
                let sid = store.active_session_id.clone();
                push_get_effect(
                    store,
                    &format!("chat:{ak}"),
                    &chat_history_url(&ak, Some(&sid), SESSION_INITIAL_TAIL_LIMIT),
                );
                if stage == "queued" {
                    let sid_q = format!("&sessionId={}", urlencode_component(&sid));
                    push_get_effect(
                        store,
                        &format!("chat_queue:{ak}"),
                        &format!("chat/queue?agentKey={enc}{sid_q}"),
                    );
                }
            }
            queue_active_session_live_journal(store);
        } else if kind.starts_with("tool.")
            || kind.starts_with("model.")
            || kind.starts_with("turn.")
            || kind.starts_with("journal.")
            || kind.starts_with("checkpoint.")
        {
            let ev_tid = inline_task_id
                .as_deref()
                .or_else(|| str_or(&val, "taskId", "task_id"))
                .or_else(|| val.get("data").and_then(|d| str_or(d, "taskId", "task_id")));
            let top_live = find_top_live_task_ids_for_session(store, 2);
            let target_tid = ev_tid
                .filter(|id| {
                    top_live.iter().any(|t| t == id)
                        || store.active_drill_task_id.as_deref() == Some(*id)
                })
                .map(str::to_string)
                .or_else(|| ev_tid.is_none().then(|| top_live.first().cloned()).flatten());
            if let Some(tid) = target_tid {
                let enc_tid = urlencode_component(&tid);
                push_get_effect(
                    store,
                    &format!("live_journal:{tid}"),
                    &format!("api/tasks/{enc_tid}"),
                );
            }
            push_get_effect(
                store,
                "runtime_status",
                "api/runtime/status?includeTasks=true&limit=150",
            );
        } else if kind == "session.updated" {
            let ev_ak = str_or(&val, "agentKey", "agent_key")
                .or_else(|| val.get("data").and_then(|d| str_or(d, "agentKey", "agent_key")));
            if let Some(ak) = ev_ak {
                let enc = urlencode_component(ak);
                push_get_effect(
                    store,
                    &format!("agent_sessions:{ak}"),
                    &format!("agent/sessions?agentKey={enc}&limit=30"),
                );
            } else {
                push_get_effect(store, "agent_sessions", "agent/sessions?limit=30");
            }
        } else if kind.starts_with("chat.") {
            let ev_ak = str_or(&val, "agentKey", "agent_key")
                .or_else(|| val.get("data").and_then(|d| str_or(d, "agentKey", "agent_key")));
            let ev_sid = str_or(&val, "sessionId", "session_id")
                .or_else(|| val.get("data").and_then(|d| str_or(d, "sessionId", "session_id")));
            let target_ak = match ev_ak {
                Some(ak) if ak == store.active_agent_key => Some(ak.to_string()),
                None => Some(store.active_agent_key.clone()),
                Some(_) => None,
            };
            if let Some(ak) = target_ak {
                let enc = urlencode_component(&ak);
                let matches_active_sid = ev_sid.is_none_or(|s| {
                    ha_types::normalize_session_id(Some(s)) == store.active_session_id
                });
                if !matches_active_sid {
                    push_get_effect(
                        store,
                        &format!("agent_sessions:{ak}"),
                        &format!("agent/sessions?agentKey={enc}&limit=30"),
                    );
                } else if kind.starts_with("chat.queue") {
                    let sid_q = format!("&sessionId={}", urlencode_component(&store.active_session_id));
                    push_get_effect(
                        store,
                        &format!("chat_queue:{ak}"),
                        &format!("chat/queue?agentKey={enc}{sid_q}"),
                    );
                } else {
                    push_get_effect(
                        store,
                        &format!("chat:{ak}"),
                        &chat_history_url(&ak, Some(&store.active_session_id), SESSION_INITIAL_TAIL_LIMIT),
                    );
                }
            }
        } else if kind.starts_with("task.") {
            if inline_task_id.is_none() {
                push_get_effect(
                    store,
                    "runtime_status",
                    "api/runtime/status?includeTasks=true&limit=150",
                );
            }
            let ev_tid = inline_task_id
                .as_deref()
                .or_else(|| str_or(&val, "taskId", "task_id"))
                .or_else(|| val.get("data").and_then(|d| str_or(d, "taskId", "task_id")));
            let top_live = find_top_live_task_ids_for_session(store, 2);
            if let Some(tid) = ev_tid
                .filter(|id| {
                    top_live.iter().any(|t| t == id)
                        || store.active_drill_task_id.as_deref() == Some(*id)
                })
                .map(str::to_string)
                .or_else(|| ev_tid.is_none().then(|| top_live.first().cloned()).flatten())
            {
                let enc_tid = urlencode_component(&tid);
                push_get_effect(
                    store,
                    &format!("live_journal:{tid}"),
                    &format!("api/tasks/{enc_tid}"),
                );
            }
            let ak = store.active_agent_key.clone();
            let pending_for_ak = store
                .pending_submission
                .as_ref()
                .is_some_and(|p| p.agent_key == ak);
            if matches!(
                inline_task_status,
                Some(TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Stopped | TaskStatus::Waiting)
            ) || matches!(
                kind,
                "task.created"
                    | "task.started"
                    | "task.stopped"
                    | "task.succeeded"
                    | "task.failed"
                    | "task.waiting"
                    | "task.completed"
            ) || pending_for_ak
            {
                let sid = store.active_session_id.clone();
                push_get_effect(
                    store,
                    &format!("chat:{ak}"),
                    &chat_history_url(&ak, Some(&sid), SESSION_INITIAL_TAIL_LIMIT),
                );
            }
            if kind.contains("approval") {
                push_get_effect(store, "approvals", "api/approvals/inbox");
            }
            if let Some(drilled_tid) = store.active_drill_task_id.clone() {
                if ev_tid.is_none() || ev_tid == Some(drilled_tid.as_str()) {
                    on_task_drilled(store, &drilled_tid);
                }
            }
        } else if kind.starts_with("approval.") {
            push_get_effect(store, "approvals", "api/approvals/inbox");
        } else if kind.starts_with("bug.") {
            push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
        } else if kind.starts_with("memory.") {
            push_get_effect(store, "memory", "api/memory/pending");
        } else if kind.starts_with("workspace.") || kind.starts_with("project.") {
            push_get_effect(store, "workspaces", "api/workspaces");
        } else if kind.starts_with("provider.") || kind == "providers.updated" {
            push_get_effect(store, "providers_config", "api/providers");
        } else if kind.starts_with("mcp.") {
            queue_mcp_hydration(store);
        } else if kind.starts_with("design.") {
            let pid = store.active_project_id.clone();
            if pid.is_empty() {
                push_get_effect(store, "design:global", "design/list");
            } else {
                let enc_pid = urlencode_component(&pid);
                push_get_effect(
                    store,
                    &format!("design:{pid}"),
                    &format!("design/list?projectId={enc_pid}"),
                );
            }
        } else if kind == "daemon.update_ready" || kind.starts_with("ota.") {
            push_get_effect(store, "ota_status", "api/daemon/update/status");
        }
    }
}
