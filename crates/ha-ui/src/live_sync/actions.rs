// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::mux;
use ha_types::circuit_ops::{when, on_some, mux2_lazy, mux_opt_lazy};
use crate::ops::RemoteAuthIssueKind;

pub fn on_prompt_submitted(
    store: &mut UiV2AppStore,
    prompt_body: &str,
    target_ref: Option<&TargetTaskRef>,
    images: &[(String, String)],
    submit_mode: &str,
    interactive_mode: Option<&str>,
) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let steer_target = images
        .is_empty()
        .then(|| target_ref.filter(|r| r.mode == "instruct"))
        .flatten()
        .filter(|tref| {
            store
                .sse_store
                .get_task(&tref.task_id)
                .is_some_and(|t| t.status.is_live())
        });
    let did_steer = steer_target.is_some();
    on_some(steer_target, |tref| {
        let enc_tid = urlencode_component(&tref.task_id);
        let steer_json = format!("{{\"directive\":{}}}", q(prompt_body));
        push_post_raw(
            store,
            "chat_send",
            &format!("api/tasks/{enc_tid}/steer"),
            "task.steer",
            steer_json,
        );
    });
    let Some(()) = (!did_steer).then_some(()) else { return; };

    let ak = store.active_agent_key.clone();
    let mut body = String::with_capacity(prompt_body.len() + 224);
    body.push_str("{\"agentKey\":");
    body.push_str(&q(&ak));
    on_some(interactive_mode, |im| { body.push_str(",\"agentMode\":"); body.push_str(&q(im)); });
    when(!store.active_session_id.trim().is_empty(), || { body.push_str(",\"sessionId\":");
        body.push_str(&q(store.active_session_id.trim())); });
    on_some(target_ref, |tref| { body.push_str(",\"taskId\":");
        body.push_str(&q(&tref.task_id)); });
    let mode_val = mux2_lazy(submit_mode == "queue", || { "queue" }, || { "steer" });
    body.push_str(",\"mode\":");
    body.push_str(&q(mode_val));
    body.push_str(",\"input\":");
    body.push_str(&q(prompt_body));
    when(!prompt_body.trim_start().starts_with('/'), || {
        on_some(store.resolved_active_provider_id_and_model(), |(pid, model)| {
            body.push_str(",\"providerId\":");
            body.push_str(&q(&pid));
            when(!model.is_empty(), || {
                body.push_str(",\"modelOverride\":");
                body.push_str(&q(&model));
            });
        });
    });
    when(store.pending_ingress_transfer.as_ref().is_some_and(|p| p.agent_key == ak && p.target_session_id == store.active_session_id.trim()), || {
        body.push_str(",\"confirmTransferIngress\":true");
    });
    when(!store.selected_mcp_servers.is_empty() && !prompt_body.trim_start().starts_with('/'), || { let mut sorted_mcp = store.selected_mcp_servers.clone();
        sorted_mcp.sort();
        sorted_mcp.dedup();
        body.push_str(",\"selectedMcpServers\":[");
        for (i, srv) in sorted_mcp.iter().enumerate() {
            when(i > 0, || { body.push(','); });
            body.push_str(&q(srv));
        }
        body.push(']'); });
    when(!images.is_empty(), || { body.push_str(",\"images\":[");
        for (i, (mt, raw_data)) in images.iter().enumerate() {
            when(i > 0, || { body.push(','); });
            let clean_mt = mux2_lazy(mt.trim().is_empty(), || { "image/png" }, || { mt.trim() });
            let trimmed = raw_data.trim();
            let data_url = mux2_lazy(trimmed.starts_with("data:"), || { trimmed.to_string() }, || { format!("data:{clean_mt};base64,{trimmed}") });
            body.push_str("{\"mimeType\":");
            body.push_str(&q(clean_mt));
            body.push_str(",\"dataUrl\":");
            body.push_str(&q(&data_url));
            body.push('}');
        }
        body.push(']'); });
    body.push('}');
    push_post_raw(store, "chat_send", "api/chat", "chat.send", body);
}

pub fn on_chat_session_selected(store: &mut UiV2AppStore, agent_key: &str, session_id: &str) {
    trim_session_slot_to_tail(store, agent_key, Some(session_id));
    dispatch_agent_session_mutation(store, agent_key, "session_select", session_id);
    queue_session_hydration(store, agent_key);
}

pub fn on_chat_session_created(store: &mut UiV2AppStore, agent_key: &str, kind: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let clean_kind = mux2_lazy(
        kind.trim().is_empty(),
        || mux2_lazy(store.is_ceo_agent_key(agent_key), || "sub", || "new"),
        || kind.trim(),
    );
    push_op_json(
        store,
        &format!("op:agent.session_create:{agent_key}"),
        "agent",
        agent_key,
        "session_create",
        &format!("\"kind\":{}", q(clean_kind)),
    );
}

fn dispatch_agent_session_mutation(
    store: &mut UiV2AppStore,
    agent_key: &str,
    op_name: &str,
    session_id: &str,
) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    push_op_json(
        store,
        &format!("op:agent.{op_name}:{agent_key}"),
        "agent",
        agent_key,
        op_name,
        &format!("\"sessionId\":{}", q(session_id)),
    );
}

pub fn on_chat_session_archived(store: &mut UiV2AppStore, agent_key: &str, session_id: &str) {
    dispatch_agent_session_mutation(store, agent_key, "session_archive", session_id);
}

pub fn on_chat_session_deleted(store: &mut UiV2AppStore, agent_key: &str, session_id: &str) {
    dispatch_agent_session_mutation(store, agent_key, "session_delete", session_id);
}

pub fn on_chat_session_restored(store: &mut UiV2AppStore, agent_key: &str, session_id: &str) {
    dispatch_agent_session_mutation(store, agent_key, "session_restore", session_id);
}

pub fn on_chat_session_revived(
    store: &mut UiV2AppStore,
    agent_key: &str,
    session_id: &str,
    confirm_transfer: bool,
) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    push_op_json(
        store,
        &format!("op:agent.session_revive:{agent_key}"),
        "agent",
        agent_key,
        "session_revive",
        &format!(
            "\"sessionId\":{},\"confirmTransferIngress\":{}",
            q(session_id),
            mux2_lazy(confirm_transfer, || "true", || "false")
        ),
    );
}

pub fn on_confirm_ingress_transfer(
    store: &mut UiV2AppStore,
    pending: &crate::store::PendingIngressTransfer,
) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let has_prompt = pending
        .pending_prompt
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    on_some(pending.pending_prompt.as_deref().filter(|s| !s.trim().is_empty()), |prompt_text| {
        let mut body = String::with_capacity(prompt_text.len() + 200);
        body.push_str("{\"agentKey\":");
        body.push_str(&q(&pending.agent_key));
        body.push_str(",\"sessionId\":");
        body.push_str(&q(&pending.target_session_id));
        body.push_str(",\"mode\":\"steer\",\"confirmTransferIngress\":true,\"input\":");
        body.push_str(&q(prompt_text));
        body.push('}');
        push_post_raw(store, "chat_send", "api/chat", "chat.send", body);
    });
    when(!has_prompt, || {
        on_chat_session_revived(store, &pending.agent_key, &pending.target_session_id, true);
    });
}

pub fn on_ui_state_changed(store: &mut UiV2AppStore) {
    let should_save = store.live_sync_enabled
        && (store.ui_state_hydrated
            || store.ui_state_user_mutated_prefs
            || store.ui_state_user_navigated);
    let Some(()) = should_save.then_some(()) else { return; };
    store
        .pending_http_effects
        .retain(|eff| eff.tag != "op:runtime.save_ui_state");
    let mut parts = Vec::with_capacity(10);
    when(!store.active_project_id.trim().is_empty(), || {
        parts.push(format!("\"activeProjectId\":{}", q(store.active_project_id.trim())));
    });
    when(!store.active_agent_key.trim().is_empty(), || {
        parts.push(format!("\"activeAgentKey\":{}", q(store.active_agent_key.trim())));
    });
    when(!store.active_session_id.trim().is_empty(), || {
        parts.push(format!("\"activeSessionId\":{}", q(store.active_session_id.trim())));
    });
    let session_entries: Vec<String> = store
        .active_session_by_agent
        .iter()
        .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
        .map(|(k, v)| format!("{}:{}", q(k.trim()), q(v.trim())))
        .collect();
    parts.push(format!("\"activeSessionByAgent\":{{{}}}", session_entries.join(",")));
    when(!store.active_center_tab.trim().is_empty(), || {
        parts.push(format!("\"activeCenterTab\":{}", q(store.active_center_tab.trim())));
    });
    let tm_agents: Vec<String> = store
        .tech_master_mode_agents
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| q(s.trim()))
        .collect();
    parts.push(format!("\"techMasterModeAgents\":[{}]", tm_agents.join(",")));
    let hist_projs: Vec<String> = store
        .expanded_history_projects
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| q(s.trim()))
        .collect();
    parts.push(format!("\"expandedHistoryProjects\":[{}]", hist_projs.join(",")));
    let expanded_folds: Vec<String> = store
        .folds
        .expanded_keys()
        .into_iter()
        .filter(|k| !UiV2AppStore::is_transient_fold_key(k))
        .map(|k| q(&k))
        .collect();
    parts.push(format!("\"expandedFolds\":[{}]", expanded_folds.join(",")));
    let collapsed_folds: Vec<String> = store
        .folds
        .collapsed_keys()
        .into_iter()
        .filter(|k| !UiV2AppStore::is_transient_fold_key(k))
        .map(|k| q(&k))
        .collect();
    parts.push(format!("\"collapsedFolds\":[{}]", collapsed_folds.join(",")));
    let sidebar_flag = mux2_lazy(store.drawer.left_sidebar_collapsed, || "true", || "false");
    parts.push(format!("\"leftSidebarCollapsed\":{sidebar_flag}"));
    let extra = parts.join(",");
    push_op_json(
        store,
        "op:runtime.save_ui_state",
        "runtime",
        "global",
        "save_ui_state",
        &extra,
    );
}

pub fn on_turbo_toggled(store: &mut UiV2AppStore) {
    let mode = mux2_lazy(store.provider_model.turbo_enabled, || { "turbo" }, || { "re-auto" });
    store.remote_flags.status_notice = Some(format!("执行沙箱模式已切换为 `{mode}`"));
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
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
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let merge = store.queued_prompt_items.len() >= 2;
    when(merge, || {
        let ak = store.active_agent_key.clone();
        let mut ids_json = String::from("[");
        for (i, item) in store.queued_prompt_items.iter().enumerate() {
            when(i > 0, || { ids_json.push(','); });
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
    });
    when(!merge, || {
        let first_id = store.queued_prompt_items.first().map(|f| f.id.clone());
        on_some(first_id, |item_id| {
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
        });
    });

}

pub fn on_turn_rerun(store: &mut UiV2AppStore, seq: u64, prompt: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let ak = store.active_agent_key.clone();
    let sid = store.active_session_id.clone();
    push_op_json(
        store,
        &format!("op:agent.session_rerun:{ak}"),
        "agent",
        &ak,
        "session_rerun",
        &format!("\"seq\":{seq},\"sessionId\":{},\"input\":{}", q(&sid), q(prompt)),
    );
}

pub fn on_ask_user_resolved(store: &mut UiV2AppStore, turn_id: &str, chosen_option: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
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
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let accept_close = op == "accept_close";
    let stop = op == "stop";
    let simple = matches!(
        op,
        "resume" | "reopen" | "archive" | "unarchive" | "remove" | "audit" | "approval_audit"
    );
    let inspect_stall = op == "inspect_stall";
    let approve_or_reject = matches!(op, "approve" | "reject");
    when(accept_close, || {
        push_op_json(
            store,
            &format!("op:task.close:{task_id}"),
            "task",
            task_id,
            "close",
            "\"actor\":\"user\",\"note\":\"UI V2 验收关闭\"",
        );
    });
    when(stop, || {
        push_op_json(
            store,
            &format!("op:task.stop:{task_id}"),
            "task",
            task_id,
            "stop",
            "\"reason\":\"stopped from UI V2\"",
        );
    });
    when(simple, || {
        let effective_op = mux::mux2_lazy(
            op == "resume",
            (),
            |_| {
                let status = store.sse_store.get_task(task_id).map(|t| t.status);
                crate::ops::resolve_ui_resume_http_op(status)
            },
            |_| op,
        );
        push_op_json(
            store,
            &format!("op:task.{effective_op}:{task_id}"),
            "task",
            task_id,
            effective_op,
            "",
        );
        store.remote_flags.status_notice =
            Some(format!("已对任务 `{task_id}` 执行 `{effective_op}`"));
    });
    when(inspect_stall, || {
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
    });
    when(approve_or_reject, || {
        push_op_json(
            store,
            &format!("op:task.approve:{task_id}"),
            "task",
            task_id,
            "approve",
            &format!("\"decision\":{},\"actor\":\"human\"", q(op)),
        );
    });

}

pub fn on_workspace_created(store: &mut UiV2AppStore, name: &str, cwd: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    push_op_json(
        store,
        "op:workspace.create",
        "workspace",
        "new",
        "create",
        &format!("\"name\":{},\"cwd\":{}", q(name), q(cwd)),
    );
}

pub fn on_workspace_updated(store: &mut UiV2AppStore, ws_id: &str, name: &str, cwd: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let fields: Vec<String> = [("name", name.trim()), ("cwd", cwd.trim())]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("\"{k}\":{}", q(v)))
        .collect();
    push_op_json(
        store,
        &format!("op:workspace.update:{ws_id}"),
        "workspace",
        ws_id,
        "update",
        &fields.join(","),
    );
}

pub fn on_project_updated(
    store: &mut UiV2AppStore,
    project_id: &str,
    name: &str,
    cwd: &str,
    max_concurrency: Option<u32>,
) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let mut fields: Vec<String> = [("name", name.trim()), ("cwd", cwd.trim())]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| format!("\"{k}\":{}", q(v)))
        .collect();
    on_some(max_concurrency, |raw| {
        let max_c = raw.clamp(1, 32);
        let high_c = mux2_lazy(max_c >= 3, || "true", || "false");
        fields.push(format!("\"maxConcurrency\":{max_c}"));
        fields.push(format!("\"highConcurrency\":{high_c}"));
    });
    push_op_json(
        store,
        &format!("op:project.update:{project_id}"),
        "project",
        project_id,
        "update",
        &fields.join(","),
    );
}

pub fn on_allowed_path_added(store: &mut UiV2AppStore, path: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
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

fn encode_provider_persist_project_override(
    store: &UiV2AppStore,
    plan: &crate::provider_routing::ProviderPersistPlan,
) -> Option<String> {
    let crate::provider_routing::ProviderPersistPlan::ProjectOverride {
        project_id,
        clear,
        sync_agent_key,
    } = plan
    else {
        return None;
    };
    let pid = project_id.trim();
    let Some(()) = (!pid.is_empty()).then_some(()) else { return None; };
    let mut parts = vec![format!("\"projectId\":{}", q(pid))];
    when(*clear, || {
        parts.push("\"clearProjectOverride\":true".to_string());
    });
    when(!*clear, || {
        on_some(store.project_provider_overrides.get(pid), |ov| {
            when(!ov.default_provider.trim().is_empty(), || {
                parts.push(format!("\"defaultProvider\":{}", q(ov.default_provider.trim())));
            });
            when(!ov.default_model.trim().is_empty(), || {
                parts.push(format!("\"defaultModel\":{}", q(ov.default_model.trim())));
            });
            when(!ov.default_fallback_provider.trim().is_empty(), || {
                parts.push(format!(
                    "\"defaultFallbackProvider\":{}",
                    q(ov.default_fallback_provider.trim())
                ));
            });
            when(!ov.default_fallback_model.trim().is_empty(), || {
                parts.push(format!(
                    "\"defaultFallbackModel\":{}",
                    q(ov.default_fallback_model.trim())
                ));
            });
            when(!ov.default_failover_strategy.trim().is_empty(), || {
                parts.push(format!(
                    "\"defaultFailoverStrategy\":{}",
                    q(ov.default_failover_strategy.trim())
                ));
            });
            let sub_json = super::generic_ops::serialize_role_routing_map_with_effort(
                &ov.subagent_defaults,
            );
            parts.push(format!("\"subagentDefaults\":{sub_json}"));
        });
    });
    on_some(sync_agent_key.as_deref().filter(|s| !s.trim().is_empty()), |ak| {
        parts.push(format!("\"syncOpenSessionAgentKey\":{}", q(ak.trim())));
    });
    Some(parts.join(","))
}

fn encode_provider_persist_ceo_override(
    store: &UiV2AppStore,
    plan: &crate::provider_routing::ProviderPersistPlan,
) -> Option<String> {
    let crate::provider_routing::ProviderPersistPlan::CeoOverride { sync_agent_key } = plan else {
        return None;
    };
    let mut parts = vec!["\"routingScope\":\"ceo\"".to_string()];
    let ceo_slot = store.role_routing.get("ceo").cloned().unwrap_or_default();
    parts.push(format!("\"defaultProvider\":{}", q(ceo_slot.provider.trim())));
    parts.push(format!("\"defaultModel\":{}", q(ceo_slot.model.trim())));
    let mut ceo_only = std::collections::BTreeMap::new();
    ceo_only.insert("ceo".to_string(), ceo_slot);
    let sub_json = super::generic_ops::serialize_role_routing_map_with_effort(&ceo_only);
    parts.push(format!("\"subagentDefaults\":{sub_json}"));
    on_some(sync_agent_key.as_deref().filter(|s| !s.trim().is_empty()), |ak| {
        parts.push(format!("\"syncOpenSessionAgentKey\":{}", q(ak.trim())));
    });
    Some(parts.join(","))
}

fn encode_provider_persist_global_defaults(
    store: &UiV2AppStore,
    plan: &crate::provider_routing::ProviderPersistPlan,
) -> Option<String> {
    let crate::provider_routing::ProviderPersistPlan::GlobalDefaults {
        include_global_defaults,
        role_only,
        sync_agent_key,
    } = plan
    else {
        return None;
    };
    let mut parts = Vec::new();
    when(*include_global_defaults, || {
        parts.push(format!(
            "\"defaultProvider\":{}",
            q(store.default_provider_id.trim())
        ));
        parts.push(format!(
            "\"defaultModel\":{}",
            q(store.default_model_id.trim())
        ));
        parts.push(format!(
            "\"defaultFallbackProvider\":{}",
            q(store.default_fallback_provider.trim())
        ));
        parts.push(format!(
            "\"defaultFallbackModel\":{}",
            q(store.default_fallback_model.trim())
        ));
    });
    let sub_json = mux_opt_lazy(
        role_only.as_deref().filter(|s| !s.trim().is_empty()),
        |rk| {
            let mut single = std::collections::BTreeMap::new();
            single.insert(
                rk.trim().to_string(),
                store.role_routing.get(rk.trim()).cloned().unwrap_or_default(),
            );
            super::generic_ops::serialize_role_routing_map_with_effort(&single)
        },
        || super::generic_ops::serialize_role_routing_map_with_effort(&store.role_routing),
    );
    parts.push(format!("\"subagentDefaults\":{sub_json}"));
    on_some(sync_agent_key.as_deref().filter(|s| !s.trim().is_empty()), |ak| {
        parts.push(format!("\"syncOpenSessionAgentKey\":{}", q(ak.trim())));
    });
    Some(parts.join(","))
}

/// Single authoritative HTTP persistence emitter for all provider / model / effort / fallback mutations.
pub fn sync_provider_persist_plan(
    store: &mut UiV2AppStore,
    plan: crate::provider_routing::ProviderPersistPlan,
) {
    let Some(()) = store.live_sync_enabled.then_some(()) else { return; };
    let Some(extra) = encode_provider_persist_project_override(store, &plan)
        .or_else(|| encode_provider_persist_ceo_override(store, &plan))
        .or_else(|| encode_provider_persist_global_defaults(store, &plan))
    else {
        return;
    };
    push_op_json(
        store,
        "op:provider.set_defaults",
        "provider",
        "defaults",
        "set_defaults",
        &extra,
    );
}

pub fn on_triage_submitted(
    store: &mut UiV2AppStore,
    domain: &str,
    picked_ids: &[String],
    approve: bool,
    force: bool,
) {
    let Some(()) = (!(!store.live_sync_enabled || picked_ids.is_empty())).then_some(()) else { return; };
    let is_approvals = domain == "approvals";
    let is_bugs = domain == "bugs" && approve;
    let is_memory = domain == "memory";
    when(is_approvals, || {
        let decision = mux2_lazy(approve, || "approve", || "reject");
        let mut items_json = String::from("\"actor\":\"human\",\"items\":[");
        for (i, id) in picked_ids.iter().enumerate() {
            when(i > 0, || { items_json.push(','); });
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
    });
    when(is_bugs, || {
        let mut ids_json = String::from("\"actor\":\"human\",\"bugIds\":[");
        for (i, id) in picked_ids.iter().enumerate() {
            when(i > 0, || { ids_json.push(','); });
            ids_json.push_str(&q(id));
        }
        ids_json.push(']');
        when(force, || {
            ids_json.push_str(",\"force\":true");
        });
        push_op_json(
            store,
            "op:bug.dispatch_batch",
            "bug",
            "batch",
            "dispatch_batch",
            &ids_json,
        );
    });
    when(is_memory, || {
        let op_name = mux2_lazy(approve, || "approve", || "remove");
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
    });

}

pub fn on_global_pause_toggled(store: &mut UiV2AppStore) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let paused = store.remote_flags.global_paused;
    when(paused, || {
        push_op_json(
            store,
            "op:runtime.stop_all",
            "runtime",
            "global",
            "stop_all",
            "\"reason\":\"UI V2 emergency pause\"",
        );
    });
    when(!paused, || {
        push_op_json(
            store,
            "op:runtime.resume_all",
            "runtime",
            "global",
            "resume_all",
            "",
        );
    });
}

pub fn on_remote_flag_toggled(store: &mut UiV2AppStore, flag: &str) {
    let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
    let is_sandbox = flag == "sandbox_fence";
    let is_low_power = flag == "low_power";
    let is_apply_ota = flag == "apply_ota";
    let is_qq = flag == "qq_gateway";
    when(is_sandbox, || {
        let body = serialize_safety_guard_body(store);
        push_put_raw(
            store,
            "put:safety_guard",
            "api/safety-guard",
            "system.safety_guard.put",
            body,
        );
    });
    when(is_low_power, || {
        let en = mux2_lazy(store.remote_flags.low_power_mode, || "true", || "false");
        let tier = mux2_lazy(
            store.remote_flags.low_power_mode,
            || "low_power",
            || "normal",
        );
        push_op_json(
            store,
            "op:system.set_power_mode",
            "system",
            "local",
            "set_power_mode",
            &format!("\"enabled\":{en},\"tier\":\"{tier}\""),
        );
    });
    when(is_apply_ota, || {
        let rel_opt = store
            .remote_flags
            .ota_staged_release_id
            .clone()
            .or_else(|| store.remote_flags.ota_staged_version.clone());
        let has_rel = rel_opt.is_some();
        on_some(rel_opt, |rel_id| {
            push_op_json(
                store,
                "op:daemon.apply_update_restart",
                "daemon",
                "local",
                "apply_update_restart",
                &format!("\"expectedReleaseId\":{}", q(&rel_id)),
            );
        });
        when(!has_rel, || {
            store.remote_flags.status_notice =
                Some("当前没有待切换的已校验热更新包".to_string());
        });
    });
    when(is_qq, || {
        let op = mux2_lazy(
            store.remote_flags.qq_gateway_on,
            || "gateway_start",
            || "gateway_stop",
        );
        push_op_json(store, &format!("op:qqbot.{op}"), "qqbot", "global", op, "");
    });

}

fn clear_stale_approval_local_state(store: &mut UiV2AppStore, tid: &str) {
    store.approval_items.retain(|it| it.id != tid);
    store.approval_selection.remove(tid);
    store.approval_audit_advice.remove(tid);
    store.approval_multi_selected.remove(tid);
    let _cleared = store
        .sse_store
        .clear_task_pending_decision_in_place(tid, None);
    on_some(store.task_details.get_mut(tid), |detail| {
        detail.waiting_question = None;
    });
    let task_turn_id = format!("task-{tid}");
    for turns in std::iter::once(&mut store.ceo_turns)
        .chain(store.project_turns.values_mut())
        .chain(store.session_turns.values_mut())
    {
        for turn in turns {
            when(turn.turn_id == tid || turn.turn_id == task_turn_id, || {
                turn.pending_ask = None;
            });
        }
    }
}

pub fn on_endpoint_switched(store: &mut UiV2AppStore) {
    let next_url = store.conn.active_url.clone();
    let sw_cmd = BridgeCommand::SwitchEndpoint {
        base_url: next_url.clone(),
    };
    when(is_bridge_command_supported(&store.bootstrap, &sw_cmd), || { store.pending_bridge_commands.push(sw_cmd); });
    when(store.live_sync_enabled, || { store.live_base_url = next_url;
        store.sse_stream_url = Some(build_sse_events_url(&store.live_base_url));
        queue_full_hydration(store); });
}

pub fn ingest_http_response(
    store: &mut UiV2AppStore,
    tag: &str,
    status_code: u16,
    content_type: &str,
    body: &str,
) {
    when(tag == "op:provider.set_defaults", || {
        store.provider_config_writes_in_flight =
            store.provider_config_writes_in_flight.saturating_sub(1);
    });
    let is_vscreen_pdp_deny = tag.starts_with("op:vscreen.")
        && status_code == 403
        && serde_json::from_str::<Value>(body).ok().is_some_and(|v| {
            v.get("decision").is_some() || v.get("blockedReason").is_some()
        });
    let issue = pipeline_runtime::operators::mux::mux2_lazy(
        is_vscreen_pdp_deny,
        (),
        |_| None,
        |_| classify_http_response_issue(status_code, Some(content_type), body),
    );
    let chat_slot_key = tag.strip_prefix("chat:").map(|agent_key| {
        let sid_opt = (agent_key == store.active_agent_key)
            .then_some(store.active_session_id.as_str());
        ha_types::effective_session_slot_key(agent_key, sid_opt)
    });
    let has_issue = issue.is_some();
    on_some(issue, |issue| {
        on_some(chat_slot_key.as_ref(), |slot_key| {
            store.chat_loading_slots.remove(slot_key);
            let msg = mux2_lazy(
                status_code == 0,
                || "网络波动或请求超时".to_string(),
                || format!("HTTP {status_code}"),
            );
            store.chat_error_slots.insert(slot_key.clone(), msg);
        });
        // Tactical fetch timeouts/network blips on mobile WebViews must not pin the shell to
        // "连接中": live transport health is owned by the /api/health probe + SSE lifecycle.
        when(issue != RemoteAuthIssueKind::RemotePermissionOrNetworkBlocked, || {
            store.auth_issue = Some(issue);
            store.conn.last_probe_ok = Some(false);
        });
    });
    let Some(()) = (!has_issue).then_some(()) else { return; };
    let status_error = status_code >= 400;
    when(status_error, || {
        when(tag == "op:provider.set_defaults", || {
            push_get_effect(store, "providers_config", "api/providers");
        });
        when(tag == "op:provider.upsert", || {
            store.provider_workbench.on_upsert_err();
        });
        when(tag == "op:provider.discover_models:editor", || {
            let err_msg = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|v| str_or(&v, "error", "message").map(str::to_string))
                .unwrap_or_else(|| format!("HTTP {status_code}"));
            store.provider_workbench.on_discover_err(err_msg);
        });
        when(tag.starts_with("op:provider.probe:"), || {
            let err_msg = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|v| str_or(&v, "error", "message").map(str::to_string))
                .unwrap_or_else(|| format!("HTTP {status_code}"));
            on_some(store.provider_workbench.on_probe_err(tag, err_msg), |notice| {
                store.remote_flags.status_notice = Some(notice);
            });
        });
        when(tag == "put:safety_guard", || {
            store.remote_flags.sandbox_fence_on = !store.remote_flags.sandbox_fence_on;
        });
        when(tag == "put:vscreen_security", || {
            store.vscreen_state.security_mode = pipeline_runtime::operators::mux::mux2(
                store.vscreen_state.security_mode == MobileDeviceSecurityMode::DailyDriver,
                MobileDeviceSecurityMode::SpareUnattended,
                MobileDeviceSecurityMode::DailyDriver,
            );
        });
        when(tag == "op:sandbox.toggle", || {
            store.sandbox_state.enabled = !store.sandbox_state.enabled;
            let err_msg = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| format!("HTTP {status_code}"));
            store.sandbox_state.last_error = err_msg;
        });
        when(tag == "op:sandbox.exec", || {
            let parsed = serde_json::from_str::<Value>(body).ok();
            let err_msg = parsed
                .as_ref()
                .and_then(|v| str_or(v, "error", "blockedReason"))
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {status_code}"));
            let blocked = parsed
                .as_ref()
                .and_then(|v| v.get("blockedReason").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            store.sandbox_state.exec_in_flight = false;
            store.sandbox_state.last_exec = Some(PRootSandboxExecResultState {
                ok: false,
                shell_mode: store.sandbox_state.shell_mode.clone(),
                fallback: false,
                command: store.sandbox_state.last_command.clone(),
                stdout: String::new(),
                stderr: err_msg.clone(),
                exit_code: None,
                duration_ms: None,
                blocked_reason: blocked,
                error: err_msg,
            });
        });
        when(tag.starts_with("op:vscreen."), || {
            let parsed = serde_json::from_str::<Value>(body).ok();
            let vs = &mut store.vscreen_state;
            vs.in_flight = false;
            on_some(parsed.as_ref(), |v| {
                on_some(str_or(v, "blockedReason", "reason"), |r| {
                    vs.blocked_reason = r.trim().to_string();
                });
                vs.conflict_paused = v.get("conflictPaused").and_then(Value::as_bool).unwrap_or(false);
                vs.requires_human = v.get("requiresHuman").and_then(Value::as_bool).unwrap_or(false);
                when(v.get("decision").and_then(Value::as_str) == Some("deny") && vs.blocked_reason.is_empty(), || {
                    vs.blocked_reason = "deny".to_string();
                });
            });
            let err_msg = parsed
                .as_ref()
                .and_then(|v| str_or(v, "error", "reason").or_else(|| v.get("blockedReason").and_then(Value::as_str)))
                .map(str::to_string)
                .unwrap_or_else(|| format!("HTTP {status_code}"));
            store.vscreen_state.last_error = err_msg;
        });
        when(tag == "chat_send", || {
            store.pending_submission = None;
        });
        when(tag == "chat_sessions_search", || {
            store.global_search_loading = false;
        });
        when(tag == "fs_dirs", || {
            store.ws_dir_browser.loading = false;
            store.ws_dir_browser.error = Some(format!("读取目录失败 (HTTP {status_code})"));
        });
        let detail = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| str_or(&v, "error", "message").map(str::to_string));
        on_some(chat_slot_key.as_ref(), |slot_key| {
            store.chat_loading_slots.remove(slot_key);
            let msg = detail
                .clone()
                .unwrap_or_else(|| format!("HTTP {status_code}"));
            store.chat_error_slots.insert(slot_key.clone(), msg);
        });
        when(tag == "op:a11y.action", || {
            store.mobile_exec.a11y_last_action_msg = detail
                .clone()
                .unwrap_or_else(|| format!("操作失败 (HTTP {status_code})"));
        });
        when(
            matches!(tag, "op:android_browser.search" | "op:android_browser.op"),
            || {
                store.mobile_exec.browser_last_msg = detail
                    .clone()
                    .unwrap_or_else(|| format!("浏览器操作失败 (HTTP {status_code})"));
            },
        );
        when(tag == "op:zterm.login", || {
            store.zterm_state.auth_error = detail
                .clone()
                .unwrap_or_else(|| format!("ZTerm 登录失败 (HTTP {status_code})"));
        });
        when(tag == "op:zterm.exec", || {
            store.zterm_state.exec_in_flight = false;
            store.zterm_state.last_exec = Some(ZTermExecResultState {
                ok: false,
                device: store.zterm_state.selected_device_id.clone(),
                command: store.zterm_state.last_command.clone(),
                stdout: String::new(),
                stderr: detail
                    .clone()
                    .unwrap_or_else(|| format!("HTTP {status_code}")),
                exit_code: None,
                route_used: String::new(),
                duration_ms: None,
                timed_out: false,
                message: format!("请求失败 (HTTP {status_code})"),
            });
        });
        when(tag == "a11y_status", || {
            store.mobile_exec.a11y_connected = false;
            store.mobile_exec.a11y_shizuku_ready = false;
            store.mobile_exec.a11y_last_action_msg = "Android 无障碍桥接未就绪".to_string();
        });
        when(tag == "android_browser_status", || {
            store.mobile_exec.browser_last_msg = "Android 内置浏览器桥接未就绪".to_string();
        });
        let disposition = crate::ops::resolve_ui_http_error_disposition(
            tag,
            status_code,
            detail.as_deref(),
        );
        when(
            disposition == crate::ops::UiHttpErrorDisposition::ReconcileStaleApproval,
            || {
                on_some(tag.strip_prefix("op:task.approve:"), |tid| {
                    clear_stale_approval_local_state(store, tid);
                });
                store.remote_flags.status_error_notice = None;
                store.remote_flags.status_notice =
                    Some("该审批已处理或任务已继续，已同步最新状态".to_string());
                push_get_effect(store, "approvals", "api/approvals/inbox");
                push_get_effect(
                    store,
                    "runtime_status",
                    "api/runtime/status?includeTasks=true&limit=150",
                );
                push_get_effect(
                    store,
                    "state_snapshot",
                    "api/state/snapshot?activeLimit=150",
                );
                let ak = store.active_agent_key.clone();
                queue_session_hydration(store, &ak);
                on_some(store.active_drill_task_id.clone(), |drilled_tid| {
                    on_task_drilled(store, &drilled_tid);
                });
            },
        );
        when(
            disposition == crate::ops::UiHttpErrorDisposition::ShowUserError,
            || {
                store.remote_flags.status_notice = None;
                store.remote_flags.status_error_notice = Some(
                    crate::ops::format_ui_http_error_notice(tag, status_code, detail.as_deref()),
                );
            },
        );
    });
    let Some(()) = (!status_error).then_some(()) else { return; };

    store.auth_issue = None;
    store.conn.last_probe_ok = Some(true);
    store.live_hydrating = false;
    when(
        (tag.starts_with("op:") && tag != "op:runtime.save_ui_state")
            || tag.starts_with("put:")
            || tag == "chat_send",
        || {
            store.remote_flags.status_error_notice = None;
        },
    );

    let Ok(val) = serde_json::from_str::<Value>(body) else {
        on_some(chat_slot_key.as_ref(), |slot_key| {
            store.chat_loading_slots.remove(slot_key);
            store
                .chat_error_slots
                .insert(slot_key.clone(), "会话数据响应无效".to_string());
        });
        when(tag == "fs_dirs", || {
            store.ws_dir_browser.loading = false;
            store.ws_dir_browser.error = Some("读取目录失败：响应格式无效".to_string());
        });
        return;
    };

    when(tag == "meta", || hydrate_meta(store, &val));
    when(tag == "startup_gate", || hydrate_startup_gate(store, &val));
    when(tag == "workspaces", || {
        hydrate_workspaces(store, &val);
        store.sync_active_provider_model_from_scope_preserving_picker();
        queue_self_source_tech_master_sessions(store);
    });
    when(tag == "ui_state", || hydrate_ui_state(store, &val));
    when(tag == "fs_dirs", || {
        let current = val
            .get("current")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let parent = val
            .get("parent")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let basename = val
            .get("basename")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let exists = val.get("exists").and_then(Value::as_bool).unwrap_or(true);
        let dirs = val
            .get("dirs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let path = item
                            .get("path")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())?;
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(path);
                        Some(crate::store::FsDirEntry {
                            name: name.to_string(),
                            path: path.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        store.ws_dir_browser.current_path = current;
        store.ws_dir_browser.parent_path = parent;
        store.ws_dir_browser.basename = basename;
        store.ws_dir_browser.exists = exists;
        store.ws_dir_browser.loading = false;
        store.ws_dir_browser.error = None;
        store.ws_dir_browser.dirs = dirs;
    });
    when(tag == "providers_config", || hydrate_providers_config(store, &val));
    when(tag == "mcp_servers", || hydrate_mcp_servers(store, &val));
    when(tag == "mcp_candidates", || hydrate_mcp_candidates(store, &val));
    when(tag == "skills", || hydrate_skills(store, &val));
    when(tag.starts_with("mcp_op:"), || {
        on_some(
            val.get("toolCount")
                .or_else(|| val.get("cachedToolCount"))
                .and_then(Value::as_u64),
            |tc| {
                store.remote_flags.status_notice =
                    Some(format!("MCP 服务探活成功，共发现 {tc} 个可用工具"));
            },
        );
        queue_mcp_hydration(store);
    });
    when(tag == "nodes" || tag == "nodes_metrics", || {
        hydrate_nodes_and_metrics(store, &val)
    });
    when(
        matches!(
            tag,
            "op:cluster.designate_ceo"
                | "op:node.update_override"
                | "op:node.register_manual"
                | "op:node.archive"
                | "op:storage.set_default"
                | "op:storage.probe_node"
        ),
        || {
            let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
            when(tag == "op:node.register_manual", || {
                store.manual_node_form_open = false;
            });
            const NOTICE_ROWS: &[(&str, &str)] = &[
                ("op:cluster.designate_ceo", "已更新 Active CEO 指定"),
                ("op:node.register_manual", "已登记 Tier 0 节点并触发探活"),
                ("op:node.update_override", "已保存节点覆盖配置"),
                ("op:node.archive", "已更新节点归档状态"),
                ("op:storage.set_default", "已更新默认存储路由"),
                ("op:storage.probe_node", "操作已完成"),
            ];
            let base_notice = NOTICE_ROWS
                .iter()
                .find(|(key, _)| *key == tag)
                .map(|(_, label)| *label)
                .unwrap_or("操作已完成");
            let online = val.get("online").and_then(Value::as_bool).unwrap_or(false);
            let ms = val.get("latencyMs").and_then(Value::as_u64).unwrap_or(0);
            let err = val.get("error").and_then(Value::as_str).unwrap_or("离线");
            let probe_notice = mux::mux2_owned(
                online,
                format!("探活在线（{ms}ms）"),
                format!("探活失败：{err}"),
            );
            let success_notice = mux::mux2_owned(
                tag == "op:storage.probe_node",
                probe_notice,
                base_notice.to_string(),
            );
            let notice = mux::mux2_owned(
                ok,
                success_notice,
                val.get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("操作失败")
                    .to_string(),
            );
            store.node_action_notice = Some(notice);
            push_get_effect(store, "nodes", "api/nodes");
            push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
        },
    );
    when(
        matches!(
            tag,
            "state_snapshot" | "runtime_status" | "snapshot" | "tasks"
        ),
        || hydrate_runtime_and_tasks(store, &val),
    );
    when(tag == "approvals", || hydrate_approvals_inbox(store, &val));
    when(tag == "bugs", || hydrate_bugs_ledger(store, &val));
    when(tag == "memory", || hydrate_pending_memories(store, &val));
    when(tag == "memory_stored", || hydrate_stored_memories(store, &val));
    when(tag == "ota_status", || hydrate_ota_status(store, &val));
    when(tag == "plugin_list", || hydrate_plugin_list(store, &val));
    when(tag == "plugin_receipts", || hydrate_plugin_receipts(store, &val));
    when(tag == "upgrade_inbox", || {
        hydrate_upgrade_inbox(store, &val);
        push_get_effect(store, "bedrock_health", "api/query/bedrock/health");
        push_get_effect(
            store,
            "bedrock_tunables",
            "api/query/runtime/bedrock_tunables",
        );
    });
    when(tag == "cordis_graph", || hydrate_cordis_graph(store, &val));
    when(tag == "bedrock_health", || hydrate_bedrock_health(store, &val));
    when(tag == "bedrock_tunables", || hydrate_bedrock_tunables(store, &val));
    when(tag == "safety_guard", || hydrate_safety_guard(store, &val));
    when(tag == "put:safety_guard", || {
        hydrate_safety_guard(store, &val);
        push_get_effect(store, "safety_guard", "api/safety-guard");
    });
    when(
        tag == "android_storage_policy" || tag == "put:android_storage_policy",
        || hydrate_android_storage_policy(store, &val),
    );
    when(
        tag == "sandbox_status" || tag == "op:sandbox.toggle",
        || hydrate_sandbox_status(store, &val),
    );
    when(tag == "op:sandbox.exec", || hydrate_sandbox_exec_result(store, &val));
    when(tag == "zterm_status", || hydrate_zterm_status(store, &val));
    when(tag == "zterm_machines", || hydrate_zterm_machines(store, &val));
    when(tag == "op:zterm.login", || hydrate_zterm_auth_result(store, &val, false));
    when(tag == "op:zterm.logout", || hydrate_zterm_auth_result(store, &val, true));
    when(tag == "op:zterm.exec", || hydrate_zterm_exec_result(store, &val));
    when(
        tag == "vscreen_security" || tag == "put:vscreen_security",
        || hydrate_vscreen_security(store, &val),
    );
    when(tag == "vscreen_status", || hydrate_vscreen_status(store, &val));
    when(tag == "op:system.set_power_mode", || {
        on_some(
            val.get("powerMode")
                .and_then(|pm| pm.get("enabled"))
                .and_then(Value::as_bool),
            |pm_en| {
                store.remote_flags.low_power_mode = pm_en;
            },
        );
        store.remote_flags.status_notice = Some(
            mux::mux2(
                store.remote_flags.low_power_mode,
                "已开启低功耗节流模式（并发受限）",
                "已切回正常全速模式",
            )
            .to_string(),
        );
        push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
    });
    when(tag == "local_kernel_status", || {
        let running = val.get("running").and_then(Value::as_bool);
        let msg = mux_opt_lazy(
            running,
            |ok| pipeline_runtime::operators::mux::mux2(ok, "本地内核运行正常", "本地内核未运行"),
            || "已同步本地内核状态",
        );
        store.remote_flags.status_notice = Some(msg.to_string());
    });
    when(tag.starts_with("op:vscreen."), || hydrate_vscreen_op_result(store, tag, &val));
    when(tag == "chat_sessions_search", || hydrate_chat_sessions_search(store, &val));
    when(tag == "a11y_status", || hydrate_a11y_status(store, &val));
    when(tag == "op:a11y.action", || hydrate_a11y_action_result(store, &val));
    when(tag == "android_browser_status", || hydrate_android_browser_status(store, &val));
    when(tag == "op:android_browser.search", || hydrate_android_browser_search(store, &val));
    when(tag == "op:android_browser.op", || hydrate_android_browser_op(store, &val));
    when(tag == "daemon_permissions", || {
        hydrate_daemon_permissions(store, &val)
    });
    when(tag == "qqbot_status", || hydrate_qqbot_status(store, &val));
    when(tag == "patrol_jobs", || hydrate_patrol_jobs(store, &val));
    when(tag == "patrol_events", || hydrate_patrol_events(store, &val));
    when(tag == "usage_stats", || hydrate_usage_stats(store, &val));
    when(tag == "vault_list", || hydrate_vault_list(store, &val));
    when(tag == "browser_nodes", || hydrate_browser_nodes(store, &val));
    when(tag == "browser_frame", || hydrate_browser_frame(store, &val));
    when(
        matches!(tag, "browser_op" | "browser_takeover" | "browser_input"),
        || {
            on_some(val.get("controlMode").and_then(Value::as_str), |cm| {
                store.browser_state.control_mode = cm.to_string();
            });
            push_get_effect(store, "browser_nodes", "api/browser/nodes");
            queue_browser_frame_refresh(store);
        },
    );
    when(tag == "chat_send", || hydrate_chat_send_ack(store, &val));
    when(tag == "op:qqbot.pair_code", || {
        on_some(str_or(&val, "pairCode", "code"), |code| {
            store.remote_flags.status_notice =
                Some(format!("QQ Bot 一次性配对码：{code}"));
        });
    });
    when(tag.starts_with("op:daemon.permission_activate"), || {
        push_get_effect(store, "daemon_permissions", "daemon/permissions");
        on_some(str_or(&val, "guidance", "message"), |msg| {
            store.remote_flags.status_notice = Some(msg.to_string());
        });
    });
    when(
        matches!(tag, "op:daemon.apply_update_restart" | "op:daemon.restart"),
        || push_get_effect(store, "ota_status", "api/daemon/update/status"),
    );
    when(
        tag.starts_with("op:workspace.") || tag.starts_with("op:project."),
        || push_get_effect(store, "workspaces", "api/workspaces"),
    );
    when(tag.starts_with("op:bug."), || {
        when(tag == "op:bug.dispatch_batch", || {
            let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let dispatched = val.get("dispatchedCount").and_then(Value::as_u64).unwrap_or(0);
            let errors = val.get("errors").and_then(Value::as_array);
            let err_count = errors.map(Vec::len).unwrap_or(0);
            let first_err = errors
                .and_then(|arr| arr.first())
                .and_then(|e| e.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("未知错误");
            store.remote_flags.status_notice = Some(pipeline_runtime::operators::mux::mux2_owned(
                ok,
                format!("已向项目交互 Agent 投递 {dispatched} 项 Bug"),
                pipeline_runtime::operators::mux::mux2_owned(
                    dispatched > 0,
                    format!("部分派发：成功 {dispatched} 项，{err_count} 项失败（{first_err}）"),
                    format!("批量派发未生效：{err_count} 项失败（{first_err}）"),
                ),
            ));
        });
        push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
    });
    when(tag.starts_with("op:design."), || {
        let pid = store.active_project_id.clone();
        let pid_empty = pid.is_empty();
        when(pid_empty, || {
            push_get_effect(store, "design:global", "design/list");
        });
        when(!pid_empty, || {
            let enc_pid = urlencode_component(&pid);
            push_get_effect(
                store,
                &format!("design:{pid}"),
                &format!("design/list?projectId={enc_pid}"),
            );
        });
    });
    when(tag.starts_with("op:vault."), || {
        push_get_effect(store, "vault_list", "vault/list")
    });
    when(tag.starts_with("op:plugin."), || {
        on_some(
            val.get("rsiAutoEvolveEnabled").and_then(Value::as_bool),
            |enabled| {
                store.rsi_auto_evolve_enabled = enabled;
            },
        );
        push_get_effect(store, "plugin_list", "api/query/plugin/list");
        push_get_effect(
            store,
            "plugin_receipts",
            "api/query/plugin/rehearsal_receipts?limit=20",
        );
        push_get_effect(store, "cordis_graph", "api/query/plugin/cordis_graph");
    });
    when(tag.starts_with("op:upgrade."), || {
        push_get_effect(store, "upgrade_inbox", "api/query/upgrade/inbox_list");
        push_get_effect(store, "plugin_list", "api/query/plugin/list");
        push_get_effect(store, "cordis_graph", "api/query/plugin/cordis_graph");
    });
    when(tag == "op:runtime.set_self_source_repo", || {
        on_some(
            str_or(&val, "selfSourceRepoPath", "self_source_repo_path"),
            |path| {
                store.self_source_repo_path = Some(path.to_string());
            },
        );
        push_get_effect(store, "meta", "api/meta");
        push_get_effect(store, "workspaces", "api/workspaces");
        push_get_effect(store, "upgrade_inbox", "api/query/upgrade/inbox_list");
    });
    when(tag == "op:runtime.set_bedrock_tunables", || {
        hydrate_bedrock_tunables(store, &val);
        store.remote_flags.status_notice =
            Some("已热更新基座参数（免重启生效）".to_string());
        push_get_effect(
            store,
            "bedrock_tunables",
            "api/query/runtime/bedrock_tunables",
        );
        push_get_effect(store, "bedrock_health", "api/query/bedrock/health");
    });
    when(tag == "op:runtime.reload_settings", || {
        hydrate_bedrock_tunables(store, &val);
        store.remote_flags.status_notice =
            Some("已从磁盘 runtime-settings.json 热重载配置".to_string());
        push_get_effect(
            store,
            "bedrock_tunables",
            "api/query/runtime/bedrock_tunables",
        );
        push_get_effect(store, "bedrock_health", "api/query/bedrock/health");
    });
    when(tag.starts_with("op:memory."), || {
        push_get_effect(store, "memory", "api/memory/pending");
        push_get_effect(store, "memory_stored", "memory/stored");
    });
    when(tag.starts_with("op:patrol."), || {
        push_get_effect(store, "patrol_jobs", "patrol/jobs");
        push_get_effect(store, "patrol_events", "api/patrol/events");
    });
    when(tag.starts_with("op:provider."), || {
        let is_editor_discover = tag == "op:provider.discover_models:editor";
        let is_per_model_probe = tag.starts_with("op:provider.probe:");
        when(
            !is_editor_discover
                && !is_per_model_probe
                && (val.get("pool").is_some() || val.get("providers").is_some()),
            || {
                hydrate_providers_config(store, &val);
            },
        );
        let auth_url = str_or(&val, "authorizeUrl", "verificationUri");
        let has_auth = auth_url.is_some();
        on_some(auth_url, |auth_url| {
            store.remote_flags.status_notice =
                Some(format!("OAuth 授权已就绪，请访问：{auth_url}"));
        });
        when(tag == "op:provider.upsert", || {
            store.provider_ui_open_cell = None;
            let notice = store.provider_workbench.on_upsert_ok(&val);
            when(!has_auth, || {
                store.remote_flags.status_notice = Some(notice);
            });
        });
        when(tag == "op:provider.delete", || {
            store.provider_ui_open_cell = None;
            store.provider_workbench.on_delete_ok(
                &store.provider_pool,
                &store.default_provider_id,
                &store.active_center_tab,
            );
        });
        when(is_editor_discover, || {
            store.provider_workbench.on_discover_ok(&val);
        });
        when(is_per_model_probe, || {
            on_some(store.provider_workbench.on_probe_ok(tag, &val), |notice| {
                store.remote_flags.status_notice = Some(notice);
            });
        });
        when(!has_auth && tag == "op:provider.discover_models", || {
            on_some(val.get("models").and_then(Value::as_array).map(Vec::len), |cnt| {
                store.remote_flags.status_notice =
                    Some(format!("已自动发现并保存 {cnt} 个模型列表"));
            });
        });
        when(!is_editor_discover && !is_per_model_probe, || {
            push_get_effect(store, "providers_config", "api/providers");
            push_get_effect(
                store,
                "runtime_status",
                "api/runtime/status?includeTasks=true&limit=150",
            );
        });
    });
    when(tag.starts_with("op:chat_queue."), || {
        let ak = store.active_agent_key.clone();
        let enc = urlencode_component(&ak);
        let sid_opt = (!store.active_session_id.trim().is_empty())
            .then(|| store.active_session_id.clone());
        let queue_url = mux_opt_lazy(
            sid_opt.as_deref(),
            |sid| format!("chat/queue?agentKey={enc}&sessionId={}", urlencode_component(sid)),
            || format!("chat/queue?agentKey={enc}"),
        );
        push_get_effect(store, &format!("chat_queue:{ak}"), &queue_url);
        push_get_effect(
            store,
            &format!("chat:{ak}"),
            &chat_history_url(&ak, sid_opt.as_deref(), SESSION_INITIAL_TAIL_LIMIT),
        );
    });
    let has_create_prefix = tag.starts_with("op:agent.session_create:");
    let has_archive_prefix = tag.starts_with("op:agent.session_archive:");
    let has_delete_prefix = tag.starts_with("op:agent.session_delete:");
    let has_restore_prefix = tag.starts_with("op:agent.session_restore:");
    let has_revive_prefix = tag.starts_with("op:agent.session_revive:");
    when(has_create_prefix, || {
        let ak = tag
            .strip_prefix("op:agent.session_create:")
            .unwrap_or(&store.active_agent_key)
            .to_string();
        on_some(val.get("sessions").and_then(Value::as_array), |arr| {
            store
                .sessions_by_agent
                .insert(ak.clone(), parse_session_summary_list(arr));
        });
        on_some(str_or(&val, "sessionId", "session_id"), |sid| {
            let norm_sid = ha_types::normalize_session_id(Some(sid));
            store.active_agent_key = ak.clone();
            store.active_session_id = norm_sid.clone();
            when(!store.is_ceo_agent_key(&ak), || {
                store.active_session_by_agent.insert(ak.clone(), norm_sid);
            });
        });
        queue_session_hydration(store, &ak);
    });
    when(has_archive_prefix, || {
        let ak = tag
            .strip_prefix("op:agent.session_archive:")
            .unwrap_or(&store.active_agent_key)
            .to_string();
        let archived_sid = str_or(&val, "archivedSessionId", "sessionId").map(str::to_string);
        on_some(archived_sid.as_deref(), |asid| {
            on_some(store.sessions_by_agent.get_mut(&ak), |list| {
                for s in list.iter_mut() {
                    when(s.session_id == asid, || {
                        s.archived = true;
                    });
                }
            });
            for h in &mut store.global_search_hits {
                when(h.agent_key == ak && h.session_id == asid, || {
                    h.archived = true;
                });
            }
        });
        on_some(str_or(&val, "nextSessionId", "next_session_id"), |next_sid| {
            when(
                store.active_agent_key == ak
                    && archived_sid.as_deref() == Some(store.active_session_id.as_str()),
                || {
                    let norm_next = ha_types::normalize_session_id(Some(next_sid));
                    store.active_session_id = norm_next.clone();
                    when(!store.is_ceo_agent_key(&ak), || {
                        store
                            .active_session_by_agent
                            .insert(ak.clone(), norm_next);
                    });
                },
            );
        });
        store.remote_flags.status_notice = Some("会话已归档".to_string());
        let enc = urlencode_component(&ak);
        push_get_effect(
            store,
            &format!("agent_sessions:{ak}"),
            &format!("agent/sessions?agentKey={enc}&limit=30&includeArchived=true"),
        );
        push_get_effect(
            store,
            "runtime_status",
            "api/runtime/status?includeTasks=true&limit=150",
        );
        push_get_effect(store, "approvals", "api/approvals/inbox");
        queue_session_hydration(store, &ak);
        when(store.global_search_open, || {
            queue_session_search(store);
        });
    });
    when(has_delete_prefix, || {
        let ak = tag
            .strip_prefix("op:agent.session_delete:")
            .unwrap_or(&store.active_agent_key)
            .to_string();
        let deleted_sid = str_or(&val, "deletedSessionId", "sessionId").map(str::to_string);
        on_some(deleted_sid.as_deref(), |dsid| {
            on_some(store.sessions_by_agent.get_mut(&ak), |list| {
                list.retain(|s| s.session_id != dsid);
            });
            store
                .global_search_hits
                .retain(|h| !(h.agent_key == ak && h.session_id == dsid));
        });
        on_some(str_or(&val, "nextSessionId", "next_session_id"), |next_sid| {
            when(
                store.active_agent_key == ak
                    && deleted_sid.as_deref() == Some(store.active_session_id.as_str()),
                || {
                    let norm_next = ha_types::normalize_session_id(Some(next_sid));
                    store.active_session_id = norm_next.clone();
                    when(!store.is_ceo_agent_key(&ak), || {
                        store
                            .active_session_by_agent
                            .insert(ak.clone(), norm_next);
                    });
                },
            );
        });
        store.remote_flags.status_notice = Some("会话已删除".to_string());
        let enc = urlencode_component(&ak);
        push_get_effect(
            store,
            &format!("agent_sessions:{ak}"),
            &format!("agent/sessions?agentKey={enc}&limit=30&includeArchived=true"),
        );
        queue_session_hydration(store, &ak);
        when(store.global_search_open, || {
            queue_session_search(store);
        });
    });
    when(has_restore_prefix, || {
        let ak = tag
            .strip_prefix("op:agent.session_restore:")
            .unwrap_or(&store.active_agent_key)
            .to_string();
        let restored_sid = str_or(&val, "restoredSessionId", "sessionId").map(str::to_string);
        on_some(val.get("sessions").and_then(Value::as_array), |arr| {
            store
                .sessions_by_agent
                .insert(ak.clone(), parse_session_summary_list(arr));
        });
        on_some(restored_sid.as_deref(), |rsid| {
            for h in &mut store.global_search_hits {
                when(h.agent_key == ak && h.session_id == rsid, || {
                    h.archived = false;
                });
            }
        });
        store.remote_flags.status_notice = Some("会话已恢复".to_string());
        let enc = urlencode_component(&ak);
        push_get_effect(
            store,
            &format!("agent_sessions:{ak}"),
            &format!("agent/sessions?agentKey={enc}&limit=30&includeArchived=true"),
        );
        when(store.global_search_open, || {
            queue_session_search(store);
        });
    });
    when(has_revive_prefix, || {
        let ak = tag
            .strip_prefix("op:agent.session_revive:")
            .unwrap_or(&store.active_agent_key)
            .to_string();
        let needs_confirm = val
            .get("requiresIngressTransferConfirmation")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        when(needs_confirm, || {
            store.pending_ingress_transfer = Some(crate::store::PendingIngressTransfer {
                agent_key: str_or(&val, "agentKey", "agent_key")
                    .unwrap_or(&ak)
                    .to_string(),
                target_session_id: str_or(&val, "targetSessionId", "sessionId")
                    .unwrap_or("")
                    .to_string(),
                target_title: str_or(&val, "targetTitle", "target_title")
                    .unwrap_or("历史会话")
                    .to_string(),
                current_ingress_session_id: str_or(&val, "currentIngressSessionId", "current_ingress_session_id")
                    .unwrap_or("main")
                    .to_string(),
                current_ingress_title: str_or(&val, "currentIngressTitle", "current_ingress_title")
                    .unwrap_or("当前活跃会话")
                    .to_string(),
                pending_prompt: None,
            });
        });
        when(!needs_confirm, || {
            store.pending_ingress_transfer = None;
            on_some(val.get("sessions").and_then(Value::as_array), |arr| {
                store
                    .sessions_by_agent
                    .insert(ak.clone(), parse_session_summary_list(arr));
            });
            on_some(str_or(&val, "sessionId", "session_id"), |sid| {
                let norm_sid = ha_types::normalize_session_id(Some(sid));
                store.active_agent_key = ak.clone();
                store.active_session_id = norm_sid.clone();
                when(!store.is_ceo_agent_key(&ak), || {
                    store.active_session_by_agent.insert(ak.clone(), norm_sid);
                });
            });
            let transferred = val
                .get("transferredExternalIngress")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            when(transferred, || {
                store.remote_flags.status_notice =
                    Some("已复活此会话并接管本项目外部接收权；旧会话将停止接收后续外部投递。".to_string());
            });
            queue_session_hydration(store, &ak);
        });
    });
    when(
        tag == "agent_sessions" || tag.starts_with("agent_sessions:"),
        || hydrate_agent_sessions_map(store, &val),
    );
    when(
        (tag.starts_with("op:agent.")
            && !has_create_prefix
            && !has_archive_prefix
            && !has_revive_prefix)
            || tag.starts_with("op:ticket.")
            || tag.starts_with("op:task.")
            || tag.starts_with("op:approval_inbox.")
            || tag.starts_with("op:runtime."),
        || {
            push_get_effect(
                store,
                "runtime_status",
                "api/runtime/status?includeTasks=true&limit=150",
            );
            push_get_effect(store, "approvals", "api/approvals/inbox");
            push_get_effect(store, "startup_gate", "runtime/startup_gate");
            let ak = store.active_agent_key.clone();
            queue_session_hydration(store, &ak);
            on_some(store.active_drill_task_id.clone(), |tid| {
                on_task_drilled(store, &tid);
            });
        },
    );
    on_some(tag.strip_prefix("chat_older:"), |agent_key| {
        hydrate_chat_history(store, agent_key, &val, true)
    });
    on_some(tag.strip_prefix("chat:"), |agent_key| {
        hydrate_chat_history(store, agent_key, &val, false)
    });
    on_some(tag.strip_prefix("agent_state:"), |agent_key| {
        hydrate_agent_state(store, agent_key, &val)
    });
    on_some(tag.strip_prefix("debug_ctx:"), |agent_key| {
        hydrate_debug_context(store, agent_key, &val)
    });
    on_some(tag.strip_prefix("chat_queue:"), |agent_key| {
        hydrate_chat_queue(store, agent_key, &val)
    });
    on_some(tag.strip_prefix("task_detail:"), |task_id| {
        hydrate_task_detail(store, task_id, &val)
    });
    on_some(tag.strip_prefix("live_journal:"), |task_id| {
        hydrate_task_detail(store, task_id, &val)
    });
    on_some(tag.strip_prefix("design:"), |_proj_id| {
        hydrate_design_list(store, &val)
    });
    on_some(tag.strip_prefix("swarm_board:"), |rest| {
        let proj_id = rest.split(':').next().unwrap_or(rest);
        hydrate_swarm_board(store, proj_id, &val)
    });
    on_some(tag.strip_prefix("fs_read:"), |raw_path| {
        hydrate_fs_read(store, raw_path, &val)
    });

}

fn parse_swarm_note_entry(
    obj: &Value,
    fallback_task_id: Option<&str>,
) -> Option<crate::store::SwarmBoardNoteEntry> {
    let text = str_or(obj, "text", "summary")
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let seq = obj.get("seq").and_then(Value::as_u64).unwrap_or(0);
    let ts = str_or(obj, "ts", "timestamp").unwrap_or("").to_string();
    let from_task_id = str_or(obj, "fromTaskId", "from_task_id")
        .or(fallback_task_id)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let from_name = str_or(obj, "fromName", "from_name")
        .unwrap_or("成员")
        .to_string();
    let from_role = str_or(obj, "fromRole", "from_role")
        .unwrap_or("worker")
        .to_string();
    let kind = str_or(obj, "kind", "type")
        .unwrap_or("progress")
        .trim()
        .to_ascii_lowercase();
    Some(crate::store::SwarmBoardNoteEntry {
        seq,
        ts,
        from_task_id,
        from_name,
        from_role,
        kind,
        text,
    })
}

fn hydrate_swarm_board(store: &mut UiV2AppStore, project_id: &str, val: &Value) {
    let root_tid = str_or(val, "rootTaskId", "root_task_id")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let messages: Vec<crate::store::SwarmBoardNoteEntry> = val
        .get("messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| parse_swarm_note_entry(item, None))
                .collect()
        })
        .unwrap_or_default();
    let mut latest_by_task: BTreeMap<String, crate::store::SwarmBoardNoteEntry> = BTreeMap::new();
    on_some(
        val.get("latestNotesByTask").and_then(Value::as_object),
        |map| {
            for (tid, item) in map {
                on_some(parse_swarm_note_entry(item, Some(tid.as_str())), |entry| {
                    latest_by_task.insert(tid.clone(), entry);
                });
            }
        },
    );
    on_some(val.get("roster").and_then(Value::as_array), |roster| {
        for member in roster {
            let tid_opt = str_or(member, "taskId", "task_id")
                .map(str::trim)
                .filter(|s| !s.is_empty());
            on_some(tid_opt, |tid| {
                on_some(
                    member.get("latestNote").and_then(|v| v.as_object().map(|_| v)),
                    |note_val| {
                        on_some(parse_swarm_note_entry(note_val, Some(tid)), |entry| {
                            latest_by_task.entry(tid.to_string()).or_insert(entry);
                        });
                    },
                );
            });
        }
    });
    for msg in &messages {
        let is_note_or_progress = matches!(msg.kind.as_str(), "note" | "progress");
        when(is_note_or_progress, || {
            on_some(msg.from_task_id.as_deref(), |tid| {
                let replace = latest_by_task
                    .get(tid)
                    .is_none_or(|prev| msg.seq >= prev.seq);
                when(replace, || {
                    latest_by_task.insert(tid.to_string(), msg.clone());
                });
            });
        });
    }
    store.swarm_board_project_id = Some(project_id.to_string());
    store.swarm_board_root_task_id = root_tid;
    store.swarm_board_notes = messages;
    store.swarm_board_latest_by_task = latest_by_task;
}

pub fn ingest_sse_event(
    store: &mut UiV2AppStore,
    event_name: &str,
    seq: Option<u64>,
    data_json: &str,
) {
    store.conn.last_probe_ok = Some(true);
    store.auth_issue = None;
    let Some(()) = (!(!store.sse_store.admit_seq(seq))).then_some(()) else { return; };
    let parsed = serde_json::from_str::<Value>(data_json).ok();
    on_some(parsed, |val| {
        let mut inline_task_id: Option<String> = None;
        let mut inline_task_status: Option<TaskStatus> = None;
        let mut inline_needs_human_decision = false;
        let inline_tasks_version = val
            .get("tasksVersion")
            .or_else(|| val.get("data").and_then(|d| d.get("tasksVersion")))
            .and_then(Value::as_u64);
        // A stale-version frame must never roll back an already newer authoritative task state.
        let inline_stale_version =
            inline_tasks_version.is_some_and(|v| v < store.sse_store.last_tasks_version());
        let inline_task_val = val
            .get("task")
            .or_else(|| val.get("data").and_then(|d| d.get("task")));
        let has_inline_task = inline_task_val.is_some();
        on_some(inline_task_val, |task_val| {
            when(!inline_stale_version, || {
                let explicit_rt = extract_task_runtime_status(task_val);
                on_some(extract_task_live_telemetry(task_val), |(tid, tele)| {
                    merge_task_live_telemetry(store, tid, tele);
                });
                on_some(explicit_rt.as_ref(), |(tid, rt)| {
                    store.task_runtime_status.insert(tid.clone(), *rt);
                });
                on_some(project_task_snapshot_value(task_val), |snap| {
                    on_some(
                        crate::ops::resolve_inline_task_runtime_status(
                            explicit_rt.as_ref().map(|(_, rt)| *rt),
                            snap.status,
                            snap.archived,
                        ),
                        |resolved_rt| {
                            store
                                .task_runtime_status
                                .insert(snap.task_id.clone(), resolved_rt);
                        },
                    );
                    inline_task_id = Some(snap.task_id.clone());
                    inline_task_status = Some(snap.status);
                    inline_needs_human_decision = crate::ops::is_human_decision_required(&snap);
                    store.live_tasks_hydrated = true;
                    let _merged = store.sse_store.upsert_task_snapshot_versioned(
                        None,
                        inline_tasks_version,
                        snap,
                    );
                    recompute_project_task_counts(store);
                    store.reconcile_interactive_mode_from_live_tasks();
                });
            });
        });
        when(!inline_stale_version, || {
            when(hydrate_projection_runtime_statuses(store, &val), || {
                recompute_project_task_counts(store);
            });
        });
        when(!has_inline_task && !inline_stale_version, || {
            on_some(val.get("data"), |data_val| {
                on_some(extract_task_live_telemetry(data_val), |(tid, tele)| {
                    merge_task_live_telemetry(store, tid, tele);
                });
            });
        });
        when(!inline_stale_version, || {
        on_some(
            val.get("planSteps")
                .or_else(|| val.get("plan_steps"))
                .map(|_| &val)
                .or_else(|| {
                    val.get("data").filter(|d| {
                        d.get("planSteps").is_some() || d.get("plan_steps").is_some()
                    })
                }),
            |holder| {
                let ev_tid = inline_task_id
                    .as_deref()
                    .or_else(|| str_or(&val, "taskId", "task_id"))
                    .or_else(|| str_or(holder, "taskId", "task_id"));
                on_some(ev_tid, |tid| {
                    let steps = parse_plan_steps_value(holder);
                    let detail_steps: Vec<(String, String)> = steps
                        .iter()
                        .filter(|s| s.status != ha_types::PlanStepStatus::Removed)
                        .map(|s| (plan_step_status_str(s.status).to_string(), s.title.clone()))
                        .collect();
                    let _updated = store.sse_store.update_task_plan_steps(tid, steps);
                    on_some(store.task_details.get_mut(tid), |detail| {
                        detail.plan_steps = detail_steps;
                    });
                });
            },
        );
        });
        let kind = val.get("kind").and_then(Value::as_str).unwrap_or(event_name);
        when(kind == "task.updated" || kind == "task.model_switched", || {
            let d = val.get("data").unwrap_or(&val);
            let ev_tid = inline_task_id
                .as_deref()
                .or_else(|| str_or(d, "taskId", "task_id"))
                .or_else(|| str_or(&val, "taskId", "task_id"));
            let ev_model = str_or(d, "model", "modelOverride")
                .or_else(|| str_or(&val, "model", "modelOverride"))
                .map(str::trim)
                .filter(|s| !s.is_empty());
            on_some(ev_tid, |tid| {
                on_some(ev_model, |model| {
                    store
                        .task_live_telemetry
                        .entry(tid.to_string())
                        .or_default()
                        .model = model.to_string();
                });
            });
        });
        let reasoning_delta = val.get("data").and_then(|d| {
            d.get("reasoningDelta")
                .or_else(|| d.get("reasoning_delta"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        });
        let is_reasoning_delta = kind == "model.text" && reasoning_delta.is_some();
        when(is_reasoning_delta, || {
            let ev_tid = str_or(&val, "taskId", "task_id")
                .or_else(|| val.get("data").and_then(|d| str_or(d, "taskId", "task_id")));
            on_some(ev_tid, |tid| {
                on_some(reasoning_delta, |delta| {
                    store
                        .task_live_reasoning_stream
                        .entry(tid.to_string())
                        .or_default()
                        .push_str(delta);
                });
            });
        });
        let anomaly_rule = (!is_reasoning_delta)
            .then(|| crate::ops::resolve_task_anomaly_event(kind))
            .flatten();
        let ev_tid_owned = inline_task_id
            .clone()
            .or_else(|| str_or(&val, "taskId", "task_id").map(str::to_string))
            .or_else(|| {
                val.get("data")
                    .and_then(|d| str_or(d, "taskId", "task_id"))
                    .map(str::to_string)
            });
        let clears_reasoning = anomaly_rule.is_some_and(|r| r.clears_reasoning_stream);
        when(clears_reasoning, || {
            on_some(ev_tid_owned.as_deref(), |tid| {
                store.task_live_reasoning_stream.remove(tid);
            });
        });
        let is_anomaly_event = anomaly_rule.is_some_and(|r| r.is_anomaly);
        when(is_anomaly_event, || {
            on_some(ev_tid_owned.as_deref(), |tid| {
                on_some(anomaly_rule, |rule| {
                    let d = val.get("data").unwrap_or(&val);
                    let raw_msg = str_or(d, "message", "error")
                        .or_else(|| str_or(d, "reason", "summary"))
                        .or_else(|| str_or(&val, "message", "error"))
                        .or_else(|| str_or(&val, "reason", "summary"))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(rule.fallback_message);
                    let recovery_cls = str_or(d, "recoveryClass", "recovery_class")
                        .or_else(|| str_or(&val, "recoveryClass", "recovery_class"))
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let msg: String = raw_msg.chars().take(400).collect();
                    let evict_oldest =
                        !store.task_anomalies.contains_key(tid) && store.task_anomalies.len() >= 128;
                    when(evict_oldest, || {
                        let first_key = store.task_anomalies.keys().next().cloned();
                        on_some(first_key, |k| {
                            store.task_anomalies.remove(&k);
                        });
                    });
                    store.task_anomalies.insert(tid.to_string(), msg);
                    on_some(recovery_cls, |rc| {
                        on_some(store.task_details.get_mut(tid), |detail| {
                            detail.recovery_class = Some(rc.to_string());
                        });
                    });
                });
            });
        });
        let clears_anomaly = !is_reasoning_delta
            && (anomaly_rule.is_some_and(|r| r.clears_anomaly)
                || inline_task_status == Some(TaskStatus::Succeeded));
        when(clears_anomaly, || {
            on_some(ev_tid_owned.as_deref(), |tid| {
                store.task_anomalies.remove(tid);
                on_some(store.task_details.get_mut(tid), |detail| {
                    detail.live_steps.retain(|s| s.status != "transient_error");
                });
            });
        });
        when(kind == "zterm.auth_changed", || {
            queue_zterm_hydration(store);
        });
        when(kind.starts_with("intake."), || {
            let d = val.get("data").unwrap_or(&val);
            on_some(
                str_or(d, "requestId", "request_id")
                    .or_else(|| str_or(&val, "requestId", "request_id")),
                |req_id| {
                    let stage = str_or(d, "stage", "status")
                        .or_else(|| str_or(&val, "stage", "status"))
                        .unwrap_or("routing")
                        .to_string();
                    let ev_ak = str_or(d, "agentKey", "agent_key")
                        .or_else(|| str_or(&val, "agentKey", "agent_key"))
                        .unwrap_or("")
                        .to_string();
                    let terminal =
                        matches!(stage.as_str(), "completed" | "failed" | "stopped");
                    when(terminal, || {
                        store.active_intakes.retain(|i| i.request_id != req_id);
                    });
                    let Some(()) = (!terminal).then_some(()) else { return; };
                    let ev_sid = str_or(d, "sessionId", "session_id")
                        .or_else(|| str_or(&val, "sessionId", "session_id"));
                    let project_id =
                        str_or(d, "projectId", "project_id").map(str::to_string);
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
                    let existing_pos = store
                        .active_intakes
                        .iter()
                        .position(|i| i.request_id == req_id);
                    on_some(existing_pos, |idx| {
                        let existing = &mut store.active_intakes[idx];
                        existing.stage = stage.clone();
                        existing.attempt = attempt;
                        when(task_id.is_some(), || {
                            existing.task_id = task_id.clone();
                        });
                        when(error.is_some(), || {
                            existing.error = error.clone();
                        });
                        when(!ev_ak.is_empty(), || {
                            existing.agent_key = ev_ak.clone();
                        });
                        on_some(ev_sid, |sid| {
                            existing.session_id = ha_types::normalize_session_id(Some(sid));
                        });
                    });
                    when(existing_pos.is_none(), || {
                        store.active_intakes.push(ActiveIntakeEntry {
                            request_id: req_id.to_string(),
                            agent_key: ev_ak.clone(),
                            session_id: ha_types::normalize_session_id(ev_sid),
                            project_id,
                            stage: stage.clone(),
                            attempt,
                            task_id,
                            preview_text,
                            started_at,
                            error,
                        });
                    });
                },
            );
        });
        when(kind == "vault.credential_required", || {
            let dk = val
                .get("data")
                .and_then(|d| str_or(d, "deviceKey", "machineName"))
                .unwrap_or("远端机器");
            store.remote_flags.status_notice = Some(format!(
                "机器 `{dk}` 请求 sudo/SSH 凭证，请在右上角设置 → 权限与安全围栏 → 密码保险箱录入"
            ));
        });
        let Some(()) = (!(!store.live_sync_enabled)).then_some(()) else { return; };
        let is_snapshot_event = event_name == "snapshot";
        when(is_snapshot_event, || {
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
        });
        let is_intake = !is_snapshot_event && kind.starts_with("intake.");
        when(is_intake, || {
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
            when(
                matches!(
                    stage,
                    "dispatching" | "executing" | "queued" | "completed" | "failed" | "stopped"
                ) || pending_for_ak,
                || {
                    let enc = urlencode_component(&ak);
                    let sid = store.active_session_id.clone();
                    push_get_effect(
                        store,
                        &format!("chat:{ak}"),
                        &chat_history_url(&ak, Some(&sid), SESSION_INITIAL_TAIL_LIMIT),
                    );
                    when(stage == "queued", || {
                        let sid_q = format!("&sessionId={}", urlencode_component(&sid));
                        push_get_effect(
                            store,
                            &format!("chat_queue:{ak}"),
                            &format!("chat/queue?agentKey={enc}{sid_q}"),
                        );
                    });
                },
            );
            queue_active_session_live_journal(store);
        });
        let is_activity = !is_snapshot_event
            && !is_intake
            && !is_reasoning_delta
            && (kind.starts_with("tool.")
                || kind.starts_with("model.")
                || kind.starts_with("turn.")
                || kind.starts_with("journal.")
                || kind.starts_with("checkpoint.")
                || kind == "task.auto_recovery");
        when(is_activity, || {
            let ev_tid = inline_task_id
                .as_deref()
                .or_else(|| str_or(&val, "taskId", "task_id"))
                .or_else(|| val.get("data").and_then(|d| str_or(d, "taskId", "task_id")));
            let top_live = find_top_live_task_ids_for_session(store, 4);
            let target_tid = ev_tid
                .filter(|id| {
                    top_live.iter().any(|t| t == id)
                        || store.active_drill_task_id.as_deref() == Some(*id)
                })
                .map(str::to_string)
                .or_else(|| ev_tid.is_none().then(|| top_live.first().cloned()).flatten());
            on_some(target_tid, |tid| {
                let enc_tid = urlencode_component(&tid);
                push_get_effect(
                    store,
                    &format!("live_journal:{tid}"),
                    &format!("api/tasks/{enc_tid}"),
                );
            });
            let needs_snapshot = kind == "task.auto_recovery"
                || ev_tid.is_some_and(|id| {
                    store
                        .sse_store
                        .tasks()
                        .get(id)
                        .is_none_or(|t| !store.is_task_actually_working(t))
                });
            when(needs_snapshot, || {
                push_get_effect(
                    store,
                    "state_snapshot",
                    "api/state/snapshot?activeLimit=150",
                );
            });
        });
        let is_session_updated = !is_snapshot_event && kind == "session.updated";
        when(is_session_updated, || {
            let ev_ak = str_or(&val, "agentKey", "agent_key")
                .or_else(|| val.get("data").and_then(|d| str_or(d, "agentKey", "agent_key")));
            let had_ev_ak = ev_ak.is_some();
            on_some(ev_ak, |ak| {
                let enc = urlencode_component(ak);
                push_get_effect(
                    store,
                    &format!("agent_sessions:{ak}"),
                    &format!("agent/sessions?agentKey={enc}&limit=30&includeArchived=true"),
                );
            });
            when(!had_ev_ak, || {
                push_get_effect(store, "agent_sessions", "agent/sessions?limit=30&includeArchived=true");
            });
        });
        let is_chat = !is_snapshot_event && !is_intake && !is_session_updated && kind.starts_with("chat.");
        when(is_chat, || {
            let ev_ak = str_or(&val, "agentKey", "agent_key")
                .or_else(|| val.get("data").and_then(|d| str_or(d, "agentKey", "agent_key")));
            let ev_sid = str_or(&val, "sessionId", "session_id")
                .or_else(|| val.get("data").and_then(|d| str_or(d, "sessionId", "session_id")));
            let ev_ak_missing = ev_ak.is_none();
            on_some(
                ev_ak.filter(|ak| *ak != store.active_agent_key),
                |other_ak| {
                    let enc = urlencode_component(other_ak);
                    push_get_effect(
                        store,
                        &format!("agent_sessions:{other_ak}"),
                        &format!("agent/sessions?agentKey={enc}&limit=30&includeArchived=true"),
                    );
                },
            );
            let target_ak = ev_ak
                .and_then(|ak| (ak == store.active_agent_key).then(|| ak.to_string()))
                .or_else(|| ev_ak_missing.then(|| store.active_agent_key.clone()));
            on_some(target_ak, |ak| {
                let enc = urlencode_component(&ak);
                let matches_active_sid = ev_sid.is_none_or(|s| {
                    ha_types::normalize_session_id(Some(s)) == store.active_session_id
                });
                when(!matches_active_sid, || {
                    push_get_effect(
                        store,
                        &format!("agent_sessions:{ak}"),
                        &format!("agent/sessions?agentKey={enc}&limit=30&includeArchived=true"),
                    );
                });
                when(matches_active_sid && kind.starts_with("chat.queue"), || {
                    let sid_q =
                        format!("&sessionId={}", urlencode_component(&store.active_session_id));
                    push_get_effect(
                        store,
                        &format!("chat_queue:{ak}"),
                        &format!("chat/queue?agentKey={enc}{sid_q}"),
                    );
                });
                when(matches_active_sid && !kind.starts_with("chat.queue"), || {
                    push_get_effect(
                        store,
                        &format!("chat:{ak}"),
                        &chat_history_url(&ak, Some(&store.active_session_id), SESSION_INITIAL_TAIL_LIMIT),
                    );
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
                    queue_active_session_live_journal(store);
                });
            });
        });
        let is_task = !is_snapshot_event && !is_intake && !is_session_updated && !is_chat && kind.starts_with("task.");
        when(is_task, || {
            when(
                inline_task_id.is_none()
                    || is_anomaly_event
                    || matches!(
                        kind,
                        "task.created"
                            | "task.started"
                            | "task.stopped"
                            | "task.succeeded"
                            | "task.failed"
                            | "task.completed"
                            | "task.waiting"
                    ),
                || {
                    push_get_effect(
                        store,
                        "state_snapshot",
                        "api/state/snapshot?activeLimit=150",
                    );
                },
            );
            when(inline_task_id.is_none(), || {
                push_get_effect(
                    store,
                    "runtime_status",
                    "api/runtime/status?includeTasks=true&limit=150",
                );
            });
            let ev_tid = inline_task_id
                .as_deref()
                .or_else(|| str_or(&val, "taskId", "task_id"))
                .or_else(|| val.get("data").and_then(|d| str_or(d, "taskId", "task_id")));
            let top_live = find_top_live_task_ids_for_session(store, 4);
            on_some(
                ev_tid
                    .filter(|id| {
                        is_anomaly_event
                            || top_live.iter().any(|t| t == id)
                            || store.active_drill_task_id.as_deref() == Some(*id)
                    })
                    .map(str::to_string)
                    .or_else(|| ev_tid.is_none().then(|| top_live.first().cloned()).flatten()),
                |tid| {
                    let enc_tid = urlencode_component(&tid);
                    push_get_effect(
                        store,
                        &format!("live_journal:{tid}"),
                        &format!("api/tasks/{enc_tid}"),
                    );
                },
            );
            let ak = store.active_agent_key.clone();
            let pending_for_ak = store
                .pending_submission
                .as_ref()
                .is_some_and(|p| p.agent_key == ak);
            when(
                is_anomaly_event
                    || matches!(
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
                    ) || pending_for_ak,
                || {
                    let sid = store.active_session_id.clone();
                    push_get_effect(
                        store,
                        &format!("chat:{ak}"),
                        &chat_history_url(&ak, Some(&sid), SESSION_INITIAL_TAIL_LIMIT),
                    );
                },
            );
            let has_decision_field = val
                .get("decision")
                .or_else(|| val.get("data").and_then(|d| d.get("decision")))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            let tid_in_local_inbox = ev_tid
                .is_some_and(|id| store.approval_items.iter().any(|it| it.id == id));
            let inline_task_left_waiting =
                inline_task_id.is_some() && !inline_needs_human_decision;
            let sync_plan = crate::ops::resolve_sse_approval_sync_plan(
                kind.contains("approval"),
                has_decision_field,
                inline_needs_human_decision,
                matches!(kind, "task.waiting" | "task.blocked" | "task.escalation"),
                tid_in_local_inbox,
                inline_task_left_waiting,
            );
            when(sync_plan.prune_local_approval, || {
                on_some(ev_tid, |tid| {
                    clear_stale_approval_local_state(store, tid);
                });
            });
            when(sync_plan.refresh_inbox, || {
                push_get_effect(store, "approvals", "api/approvals/inbox");
            });
            when(sync_plan.refresh_snapshot, || {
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
            });
            on_some(store.active_drill_task_id.clone(), |drilled_tid| {
                when(ev_tid.is_none() || ev_tid == Some(drilled_tid.as_str()), || {
                    on_task_drilled(store, &drilled_tid);
                });
            });
        });
        let tail_ok = !is_snapshot_event
            && !is_intake
            && !is_activity
            && !is_session_updated
            && !is_chat
            && !is_task;
        when(tail_ok && kind.starts_with("approval."), || {
            push_get_effect(store, "approvals", "api/approvals/inbox");
        });
        when(tail_ok && kind.starts_with("bug."), || {
            push_get_effect(store, "bugs", "api/bugs?includeClosed=true&limit=60");
        });
        when(tail_ok && kind.starts_with("memory."), || {
            push_get_effect(store, "memory", "api/memory/pending");
        });
        when(
            tail_ok && (kind.starts_with("workspace.") || kind.starts_with("project.")),
            || push_get_effect(store, "workspaces", "api/workspaces"),
        );
        when(
            tail_ok && (kind.starts_with("provider.") || kind == "providers.updated"),
            || push_get_effect(store, "providers_config", "api/providers"),
        );
        when(tail_ok && kind.starts_with("mcp."), || queue_mcp_hydration(store));
        when(tail_ok && kind.starts_with("design."), || {
            let pid = store.active_project_id.clone();
            let pid_empty = pid.is_empty();
            when(pid_empty, || {
                push_get_effect(store, "design:global", "design/list");
            });
            when(!pid_empty, || {
                let enc_pid = urlencode_component(&pid);
                push_get_effect(
                    store,
                    &format!("design:{pid}"),
                    &format!("design/list?projectId={enc_pid}"),
                );
            });
        });
        when(
            tail_ok && (kind == "daemon.update_ready" || kind.starts_with("ota.")),
            || push_get_effect(store, "ota_status", "api/daemon/update/status"),
        );
        when(tail_ok && kind == "daemon.restarting", || {
            store.remote_flags.restarting_freeze = true;
        });
        when(
            tail_ok
                && kind == "swarm.board_message"
                && (store.active_center_tab == "board" || store.session_subview == "board"),
            || {
                let selected_root = store.board_selected_root_task_id.clone();
                on_some(selected_root.as_deref(), |rid| {
                    queue_swarm_board_for_root_task(store, rid);
                });
                when(selected_root.is_none(), || {
                    queue_project_swarm_board(store);
                });
            },
        );
        when(tail_ok && kind == "system.power_mode", || {
            let pm_en = val
                .get("powerMode")
                .and_then(|pm| pm.get("enabled"))
                .and_then(Value::as_bool)
                .or_else(|| {
                    val.get("data")
                        .and_then(|d| d.get("powerMode"))
                        .and_then(|pm| pm.get("enabled"))
                        .and_then(Value::as_bool)
                });
            on_some(pm_en, |en| {
                store.remote_flags.low_power_mode = en;
            });
            push_get_effect(store, "nodes_metrics", "api/nodes/metrics");
        });
    });
}
