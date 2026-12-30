// @chip:circuit-pure
use super::*;
use crate::store::{NodeRegistryRow, StoragePoolUiState};
use pipeline_runtime::operators::mux;
use ha_types::circuit_ops::{when, on_some, mux2_lazy, mux_opt_lazy};

pub(crate) fn str_or<'a>(v: &'a Value, k1: &str, k2: &str) -> Option<&'a str> {
    v.get(k1)
        .or_else(|| v.get(k2))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(crate) fn plan_step_status_str(status: ha_types::PlanStepStatus) -> &'static str {
    appsdk_table_engine::find_rule(
        &[
            (ha_types::PlanStepStatus::Pending, "pending"),
            (ha_types::PlanStepStatus::InProgress, "in_progress"),
            (ha_types::PlanStepStatus::Done, "done"),
            (ha_types::PlanStepStatus::Edited, "edited"),
            (ha_types::PlanStepStatus::Removed, "removed"),
            (ha_types::PlanStepStatus::Failed, "failed"),
            (ha_types::PlanStepStatus::Skipped, "skipped"),
        ],
        |(k, _)| *k == status,
    )
    .expect("unique plan step status label")
    .map(|(_, v)| *v)
    .unwrap_or("pending")
}

pub(crate) fn parse_plan_steps_value(v: &Value) -> Vec<ha_types::PlanStep> {
    wire_dto::parse_plan_steps_value(v)
}

pub(crate) fn parse_task_status_str(raw: &str) -> TaskStatus {
    let key = raw.trim().to_ascii_lowercase();
    let keys = [
        "created",
        "queued",
        "running",
        "waiting",
        "ready_for_review",
        "readyforreview",
        "blocked",
        "succeeded",
        "failed",
        "stopped",
    ];
    let values = [
        TaskStatus::Created,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Waiting,
        TaskStatus::ReadyForReview,
        TaskStatus::ReadyForReview,
        TaskStatus::Blocked,
        TaskStatus::Succeeded,
        TaskStatus::Failed,
        TaskStatus::Stopped,
    ];
    keys.iter()
        .position(|k| *k == key.as_str())
        .and_then(|i| values.get(i).copied())
        .unwrap_or(TaskStatus::Queued)
}

pub(crate) fn parse_subagent_role_str(raw: &str) -> Option<SubagentRole> {
    let key = raw.trim().to_ascii_lowercase();
    let keys = ["worker", "planner", "reviewer", "auditor", "tech_master", "techmaster"];
    let values = [
        SubagentRole::Worker,
        SubagentRole::Worker,
        SubagentRole::Reviewer,
        SubagentRole::Auditor,
        SubagentRole::TechMaster,
        SubagentRole::TechMaster,
    ];
    keys.iter()
        .position(|k| *k == key.as_str())
        .and_then(|i| values.get(i).copied())
}

pub(crate) fn parse_task_stage_str(raw: &str) -> Option<ha_types::TaskStage> {
    let key = raw.trim().to_ascii_lowercase();
    let keys = [
        "dispatching",
        "executing",
        "in_progress",
        "waiting_user",
        "waitinguser",
        "blocked_escalated",
        "blockedescalated",
        "ready_for_review",
        "readyforreview",
        "closed",
    ];
    let values = [
        ha_types::TaskStage::Dispatching,
        ha_types::TaskStage::Executing,
        ha_types::TaskStage::Executing,
        ha_types::TaskStage::WaitingUser,
        ha_types::TaskStage::WaitingUser,
        ha_types::TaskStage::BlockedEscalated,
        ha_types::TaskStage::BlockedEscalated,
        ha_types::TaskStage::ReadyForReview,
        ha_types::TaskStage::ReadyForReview,
        ha_types::TaskStage::Closed,
    ];
    keys.iter()
        .position(|k| *k == key.as_str())
        .and_then(|i| values.get(i).copied())
}

pub(crate) fn parse_pending_ask_value(v: &Value) -> Option<ha_types::PendingAsk> {
    wire_dto::parse_pending_ask_value(v)
}

pub(crate) fn parse_pending_approval_value(v: &Value) -> Option<ha_types::PendingApproval> {
    wire_dto::parse_pending_approval_value(v)
}

pub(crate) fn project_task_snapshot_value(outer: &Value) -> Option<TaskSnapshot> {
    wire_dto::project_task_snapshot_value(outer)
}

pub(crate) fn extract_task_live_telemetry(outer: &Value) -> Option<(String, TaskLiveTelemetry)> {
    wire_dto::extract_task_live_telemetry(outer)
}

pub(crate) fn merge_task_live_telemetry(
    store: &mut UiV2AppStore,
    task_id: String,
    tele: TaskLiveTelemetry,
) {
    let entry = store.task_live_telemetry.entry(task_id).or_default();
    when(!tele.semantic_stage.is_empty(), || {
        entry.semantic_stage = tele.semantic_stage;
        entry.wait_detail = tele.wait_detail.clone();
        entry.wait_fire_at = tele.wait_fire_at.clone();
        entry.waiting_on_timer = tele.waiting_on_timer;
    });
    when(entry.semantic_stage.is_empty() && !tele.wait_detail.is_empty(), || {
        entry.wait_detail = tele.wait_detail;
    });
    when(entry.semantic_stage.is_empty() && !tele.wait_fire_at.is_empty(), || {
        entry.wait_fire_at = tele.wait_fire_at;
    });
    when(tele.waiting_on_timer && entry.semantic_stage.is_empty(), || {
        entry.waiting_on_timer = true;
    });
    when(!tele.progress_note.is_empty(), || { entry.progress_note = tele.progress_note; });
    when(!tele.started_at.is_empty(), || { entry.started_at = tele.started_at; });
    when(!tele.last_activity_at.is_empty(), || { entry.last_activity_at = tele.last_activity_at; });
    when(!tele.model.is_empty(), || { entry.model = tele.model; });
    when(!tele.provider_id.is_empty(), || { entry.provider_id = tele.provider_id; });
    entry.step_count = entry.step_count.max(tele.step_count);
    entry.model_calls = entry.model_calls.max(tele.model_calls);
    entry.tool_calls = entry.tool_calls.max(tele.tool_calls);
    entry.input_tokens = entry.input_tokens.max(tele.input_tokens);
    entry.output_tokens = entry.output_tokens.max(tele.output_tokens);
    entry.cached_input_tokens = entry.cached_input_tokens.max(tele.cached_input_tokens);
    when(tele.last_request_input_tokens > 0, || {
        entry.last_request_input_tokens = tele.last_request_input_tokens;
        entry.last_request_output_tokens = tele.last_request_output_tokens;
        entry.last_request_cached_input_tokens = tele.last_request_cached_input_tokens;
    });
    when(tele.last_request_latency_ms > 0, || {
        entry.last_request_latency_ms = tele.last_request_latency_ms;
    });
    entry.total_latency_ms = entry.total_latency_ms.max(tele.total_latency_ms);
    entry.total_tokens = entry.total_tokens.max(tele.total_tokens);
    when(tele.context_window_tokens > 0, || {
        entry.context_window_tokens = tele.context_window_tokens;
    });
}

pub(crate) fn hydrate_active_intakes(store: &mut UiV2AppStore, val: &Value) {
    let Some(arr) = val.get("activeIntakes").and_then(Value::as_array) else {
        return;
    };
    let mut next = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(request_id) = str_or(item, "requestId", "request_id") else {
            continue;
        };
        let stage = str_or(item, "stage", "status")
            .unwrap_or("routing")
            .to_string();
        let Some(()) = (!matches!(stage.as_str(), "completed" | "failed" | "stopped"))
            .then_some(())
        else {
            continue;
        };
        let agent_key = str_or(item, "agentKey", "agent_key")
            .unwrap_or("")
            .to_string();
        let project_id = str_or(item, "projectId", "project_id").map(str::to_string);
        let attempt = item
            .get("attempt")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1);
        let task_id = str_or(item, "taskId", "task_id").map(str::to_string);
        let preview_text = str_or(item, "previewText", "text")
            .or_else(|| str_or(item, "input", "directive"))
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        let started_at = str_or(item, "startedAt", "started_at")
            .or_else(|| str_or(item, "createdAt", "updatedAt"))
            .unwrap_or("")
            .to_string();
        let session_id = ha_types::normalize_session_id(str_or(item, "sessionId", "session_id"));
        let error = str_or(item, "error", "errorMessage").map(str::to_string);
        next.push(ActiveIntakeEntry {
            request_id: request_id.to_string(),
            agent_key,
            session_id,
            project_id,
            stage,
            attempt,
            task_id,
            preview_text,
            started_at,
            error,
        });
    }
    store.active_intakes = next;
}

pub(crate) fn parse_agent_runtime_status(raw: &str) -> Option<ha_types::AgentRuntimeStatus> {
    let key = raw.trim().to_ascii_lowercase();
    let keys = ["busy", "idle", "offline"];
    let values = [
        ha_types::AgentRuntimeStatus::Busy,
        ha_types::AgentRuntimeStatus::Idle,
        ha_types::AgentRuntimeStatus::Offline,
    ];
    keys.iter()
        .position(|k| *k == key.as_str())
        .and_then(|i| values.get(i).copied())
}

pub(crate) fn extract_task_runtime_status(outer: &Value) -> Option<(String, ha_types::AgentRuntimeStatus)> {
    let v = outer.get("snapshot").unwrap_or(outer);
    let task_id = str_or(v, "taskId", "task_id")?.to_string();
    let rt_raw = str_or(outer, "runtimeStatus", "runtime_status")
        .or_else(|| str_or(v, "runtimeStatus", "runtime_status"))?;
    let rt = parse_agent_runtime_status(rt_raw)?;
    Some((task_id, rt))
}

pub(crate) fn hydrate_projection_runtime_statuses(store: &mut UiV2AppStore, val: &Value) -> bool {
    let Some(proj_val) = val
        .get("projection")
        .or_else(|| val.get("data").and_then(|d| d.get("projection")))
    else {
        return false;
    };
    let has_projects_field = proj_val
        .get("projects")
        .and_then(Value::as_object)
        .is_some();
    let parsed_full = has_projects_field
        .then(|| serde_json::from_value::<ha_types::AuthoritativeStatusProjection>(proj_val.clone()).ok())
        .flatten();
    let mut updated = false;
    on_some(parsed_full.as_ref(), |proj| {
        let accepts_version = store.authoritative_projection.is_none()
            || proj.tasks_version == 0
            || proj.tasks_version >= store.authoritative_projection_version;
        let projection_is_behind_sse = proj.tasks_version > 0
            && proj.tasks_version < store.sse_store.last_tasks_version();
        when(accepts_version, || {
            store.authoritative_projection_version =
                store.authoritative_projection_version.max(proj.tasks_version);
            let mut next_agents = BTreeMap::new();
            for (ak, info) in &proj.agents {
                on_some(parse_agent_runtime_status(&info.runtime_status), |rt| {
                    next_agents.insert(ak.clone(), rt);
                });
            }
            when(!next_agents.is_empty(), || {
                store.agent_runtime_status = next_agents;
            });
            let mut active_ids = std::collections::BTreeSet::new();
            for p_proj in proj.projects.values() {
                for rt in &p_proj.reasoning_tasks {
                    on_some(
                        rt.task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                        |tid| {
                            let is_terminal = store
                                .sse_store
                                .get_task(tid)
                                .is_some_and(|t| t.archived || t.status.is_terminal());
                            let can_mark_busy = !is_terminal
                                && (!projection_is_behind_sse
                                    || store
                                        .sse_store
                                        .get_task(tid)
                                        .is_none_or(|t| t.status == TaskStatus::Running));
                            when(can_mark_busy, || {
                                active_ids.insert(tid.to_string());
                                store
                                    .task_runtime_status
                                    .insert(tid.to_string(), ha_types::AgentRuntimeStatus::Busy);
                            });
                        },
                    );
                }
            }
            when(!projection_is_behind_sse, || {
                let stale_busy_ids: Vec<String> = store
                    .task_runtime_status
                    .iter()
                    .filter(|(tid, rt)| {
                        **rt == ha_types::AgentRuntimeStatus::Busy && !active_ids.contains(*tid)
                    })
                    .map(|(tid, _)| tid.clone())
                    .collect();
                for tid in stale_busy_ids {
                    let is_live = store
                        .sse_store
                        .get_task(&tid)
                        .is_some_and(|t| !t.archived && t.status.is_live());
                    let next_rt = mux::mux2(
                        is_live,
                        ha_types::AgentRuntimeStatus::Idle,
                        ha_types::AgentRuntimeStatus::Offline,
                    );
                    store.task_runtime_status.insert(tid, next_rt);
                }
            });
            store.authoritative_projection = Some(proj.clone());
            updated = true;
        });
    });
    when(parsed_full.is_none(), || {
        on_some(proj_val.get("agents").and_then(Value::as_object), |agents_obj| {
            let mut next = BTreeMap::new();
            for (ak, info) in agents_obj {
                on_some(str_or(info, "runtimeStatus", "runtime_status"), |rt_raw| {
                    on_some(parse_agent_runtime_status(rt_raw), |rt| {
                        next.insert(ak.clone(), rt);
                    });
                });
            }
            store.agent_runtime_status = next;
            updated = true;
        });
    });
    updated
}

pub(crate) fn recompute_project_task_counts(store: &mut UiV2AppStore) {
    let dist = crate::ops::build_global_workers_distribution(store);
    let tasks: Vec<ha_types::TaskSnapshot> = store
        .sse_store
        .tasks()
        .values()
        .filter(|t| !t.archived)
        .cloned()
        .collect();
    let all_approvals = store.synthesized_and_inbox_approvals();
    for proj in &mut store.projects {
        let mut alert_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        for t in &tasks {
            let Some(()) = ha_types::shared_task_in_project_scope(t, &proj.id)
                .then_some(())
            else {
                continue;
            };
            when(
                crate::ops::ui_task_needs_human_attention(t),
                || { alert_ids.insert(t.task_id.clone()); },
            );
        }
        for ap in &all_approvals {
            when(ap.project_id == proj.id
                || (!proj.name.is_empty()
                    && (ap.project_name == proj.name || ap.project_id == proj.name)), || { alert_ids.insert(ap.id.clone()); });
        }
        proj.running_count = dist.project_running_count(&proj.id) as u32;
        proj.alert_count = alert_ids.len() as u32;
    }
    store.sync_session_completion_watermarks();
}

pub(crate) fn hydrate_meta(store: &mut UiV2AppStore, val: &Value) {
    let meta = wire_dto::parse_meta(val);
    on_some(meta.version, |ver| { store.remote_flags.active_daemon_version = ver; });
    on_some(meta.node_id, |nid| { when(store.conn.connected_host_id == "local" || store.conn.connected_host_id.is_empty(), || { store.conn.connected_host_id = nid.clone(); });
        when(store.conn.account_handle == "本机守护进程", || { store.conn.account_handle = nid; }); });
    on_some(meta.self_source_repo_path, |path| {
        store.self_source_repo_path = Some(path);
    });
}

pub(crate) fn hydrate_startup_gate(store: &mut UiV2AppStore, val: &Value) {
    store.startup_gate_reason = wire_dto::parse_startup_gate(val);
}

pub(crate) fn parse_agent_entries(
    proj_id: &str,
    agents_val: Option<&Value>,
) -> Vec<AgentSessionEntry> {
    wire_dto::parse_agent_entries(proj_id, agents_val)
}

pub(crate) fn hydrate_workspaces(store: &mut UiV2AppStore, val: &Value) {
    let hydration = wire_dto::parse_workspaces_payload(val);
    let has_workspaces = wire_dto::apply_workspaces_hydration(store, &hydration);
    when(has_workspaces, || {
        let keep_global_ceo =
            store.active_project_id == "global" && store.scene == crate::PrimaryScene::CeoOriginHome;
        when(
            !store.projects.is_empty()
                && !keep_global_ceo
                && !store
                    .projects
                    .iter()
                    .any(|p| p.id == store.active_project_id),
            || {
                let first_pid = store.projects[0].id.clone();
                let first_ak = store.projects[0].explicit_agent_key.clone();
                store.active_project_id = first_pid;
                when(store.scene == crate::PrimaryScene::ProjectExplicitSession, || {
                    store.active_agent_key = first_ak.clone();
                    queue_session_hydration(store, &first_ak);
                });
                store.sync_active_provider_model_from_scope_preserving_picker();
            },
        );
        recompute_project_task_counts(store);
    });
}

pub(crate) fn hydrate_ui_state(store: &mut UiV2AppStore, val: &Value) {
    let ui = wire_dto::parse_ui_state(val);
    let restore_nav = !store.ui_state_user_navigated && !store.ui_state_url_pinned;
    let restore_prefs = !store.ui_state_user_mutated_prefs;
    store.ui_state_hydrated = true;

    let prev_ak = store.active_agent_key.clone();
    when(restore_nav, || {
        on_some(ui.active_project_id, |pid| {
            store.active_project_id = pid;
        });
        on_some(ui.active_agent_key, |ak| {
            store.active_agent_key = ak;
        });
        on_some(ui.active_session_id, |sid| {
            store.active_session_id = sid;
        });
        on_some(ui.active_session_by_agent, |map| {
            store.active_session_by_agent = map;
        });
        on_some(ui.active_center_tab, |tab| {
            store.active_center_tab = tab;
        });
        let is_ceo = store.active_agent_key == store.ceo_agent_key
            || store.active_agent_key.eq_ignore_ascii_case("global:ceo");
        store.scene = mux2_lazy(
            is_ceo,
            || crate::PrimaryScene::CeoOriginHome,
            || crate::PrimaryScene::ProjectExplicitSession,
        );
        when(is_ceo, || {
            store.active_project_id = "global".to_string();
        });
    });
    when(restore_prefs, || {
        on_some(ui.tech_master_mode_agents, |agents| {
            store.tech_master_mode_agents = agents;
        });
        on_some(ui.expanded_history_projects, |projects| {
            store.expanded_history_projects = projects;
        });
        let expanded_opt = ui.expanded_folds;
        let collapsed_opt = ui.collapsed_folds;
        when(expanded_opt.is_some() || collapsed_opt.is_some(), || {
            store.folds.restore_keys(
                expanded_opt.unwrap_or_default(),
                collapsed_opt.unwrap_or_default(),
            );
        });
        on_some(ui.left_sidebar_collapsed, |collapsed| {
            store.drawer.left_sidebar_collapsed = collapsed;
        });
    });
    store.sync_active_provider_model_from_scope_preserving_picker();
    when(restore_nav, || {
        let tab = store.active_center_tab.clone();
        when(tab != "session" && tab != "approvals" && !tab.is_empty(), || {
            store.drawer.active_panel_tab = tab.clone();
            store.drawer.drawer_kind = crate::ops::DrawerKind::ProjectOrGlobalPanel;
            on_panel_opened(store, &tab);
        });
        let ak_changed = store.active_agent_key != prev_ak;
        when(ak_changed, || {
            let next_ak = store.active_agent_key.clone();
            queue_session_hydration(store, &next_ak);
        });
    });
}

pub(crate) fn display_cluster_role_label(raw: &str) -> &'static str {
    mux::mux2(raw == "active_ceo", "Active CEO", "Node Master")
}

pub(crate) fn hydrate_nodes_and_metrics(store: &mut UiV2AppStore, val: &Value) {
    let Some(nodes_arr) = val.get("nodes").and_then(Value::as_array) else {
        return;
    };
    let is_full_registry = val.get("storagePool").is_some()
        || nodes_arr.iter().any(|n| n.get("nodeType").is_some());
    mux::mux2_lazy(
        is_full_registry,
        (store, val, nodes_arr),
        |(store, val, nodes_arr)| hydrate_full_node_registry(store, val, nodes_arr),
        |(store, _val, nodes_arr)| hydrate_legacy_node_metrics(store, nodes_arr),
    );
}

fn hydrate_full_node_registry(store: &mut UiV2AppStore, val: &Value, nodes_arr: &[Value]) {

        store.active_ceo_node_id = val
            .get("activeCeoNodeId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        store.has_active_ceo = val
            .get("hasActiveCeo")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| store.active_ceo_node_id.is_some());
        store.can_mutate_global_registry = val
            .get("canMutateGlobalRegistry")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        on_some(val.get("storagePool"), |sp| {
            let mut proj_ov = Vec::new();
            on_some(sp.get("projectOverrides").and_then(Value::as_object), |map| {
                for (k, v) in map {
                    on_some(v.as_str(), |nid| {
                        proj_ov.push((k.clone(), nid.to_string()));
                    });
                }
            });
            let resolved = sp.get("resolvedDefault").filter(|v| !v.is_null());
            let alert = sp.get("failClosedAlert").filter(|v| !v.is_null());
            store.storage_pool = StoragePoolUiState {
                global_default_node_id: sp
                    .get("globalDefaultNodeId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                project_overrides: proj_ov,
                resolved_default_node_id: resolved
                    .and_then(|r| r.get("nodeId"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                resolved_default_name: resolved
                    .and_then(|r| r.get("displayName"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                resolved_scope: resolved
                    .and_then(|r| r.get("scope"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                fail_closed_node_id: alert
                    .and_then(|a| a.get("nodeId"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                fail_closed_scope: alert
                    .and_then(|a| a.get("scope"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
            };
        });

        let prev_metrics: std::collections::BTreeMap<String, (String, String)> = store
            .node_metrics
            .iter()
            .map(|m| (m.host_id.clone(), (m.cpu_mem_label.clone(), m.status_label.clone())))
            .collect();
        let mut reg_rows = Vec::with_capacity(nodes_arr.len());
        for n in nodes_arr {
            let node_id = n.get("nodeId").and_then(Value::as_str).unwrap_or("").trim();
            let Some(()) = (!node_id.is_empty()).then_some(()) else {
                continue;
            };
            let is_self = n.get("isSelf").and_then(Value::as_bool).unwrap_or(false);
            let raw_role = n
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or(mux::mux2(is_self, "active_ceo", "node_master"));
            let display_name = n
                .get("displayName")
                .or_else(|| n.get("nickname"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(node_id)
                .to_string();
            let online = n.get("online").and_then(Value::as_bool).unwrap_or(false);
            let services: Vec<String> = n
                .get("services")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let storage_spec = n.get("storageSpec").filter(|v| !v.is_null());
            let storage_protocols: Vec<String> = storage_spec
                .and_then(|s| s.get("protocols"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let (prev_cpu, prev_status) = prev_metrics
                .get(node_id)
                .cloned()
                .unwrap_or_else(|| {
                    (
                        mux::mux2_owned(online, "在线就绪".to_string(), "离线".to_string()),
                        mux::mux2_owned(online, "正常".to_string(), "离线".to_string()),
                    )
                });
            reg_rows.push(NodeRegistryRow {
                node_id: node_id.to_string(),
                display_name,
                role: raw_role.to_string(),
                role_label: display_cluster_role_label(raw_role).to_string(),
                is_self,
                online,
                has_human_agent: n.get("hasHumanAgent").and_then(Value::as_bool).unwrap_or(false),
                is_manual: n.get("isManual").and_then(Value::as_bool).unwrap_or(false),
                has_override: n.get("hasOverride").and_then(Value::as_bool).unwrap_or(false),
                archived: n.get("archived").and_then(Value::as_bool).unwrap_or(false),
                node_type: n.get("nodeType").and_then(Value::as_str).unwrap_or("host").to_string(),
                platform: n.get("platform").and_then(Value::as_str).unwrap_or("unknown").to_string(),
                services,
                agent_tier: n
                    .get("agentTier")
                    .and_then(Value::as_str)
                    .unwrap_or("tier0_remote_exec_only")
                    .to_string(),
                note: n.get("note").and_then(Value::as_str).unwrap_or("").to_string(),
                has_storage: storage_spec.is_some(),
                storage_protocols,
                storage_mount_hint: storage_spec
                    .and_then(|s| s.get("mountHint"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                storage_priority: storage_spec
                    .and_then(|s| s.get("priority"))
                    .and_then(Value::as_u64)
                    .unwrap_or(100) as u32,
                is_global_default_storage: n
                    .get("isGlobalDefaultStorage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                probe_latency_ms: n.get("probeLatencyMs").and_then(Value::as_u64),
                probe_host: n.get("probeHost").and_then(Value::as_str).unwrap_or("").to_string(),
                probe_port: n.get("probePort").and_then(Value::as_u64).map(|p| p as u16),
                endpoint_url: n.get("endpointUrl").and_then(Value::as_str).unwrap_or("").to_string(),
                cpu_mem_label: prev_cpu,
                status_label: prev_status,
            });
        }
        store.node_registry = reg_rows;
        let sel_valid = store
            .selected_node_id
            .as_deref()
            .is_some_and(|sid| store.node_registry.iter().any(|r| r.node_id == sid));
        let previous_selected = store.selected_node_id.take();
        store.selected_node_id = mux::mux2_owned(
            sel_valid,
            previous_selected,
            store
                .node_registry
                .iter()
                .find(|r| !r.archived)
                .map(|r| r.node_id.clone()),
        );
}

fn hydrate_legacy_node_metrics(store: &mut UiV2AppStore, nodes_arr: &[Value]) {
    let mut hosts = Vec::new();
    let mut metric_rows = Vec::new();

    for n in nodes_arr {
        let node_id = n
            .get("nodeId")
            .and_then(Value::as_str)
            .unwrap_or("local")
            .trim();
        let Some(()) = (!node_id.is_empty()).then_some(()) else { continue; };
        let is_self = n.get("isSelf").and_then(Value::as_bool).unwrap_or(false);
        let role = n
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or(mux2_lazy(is_self, || { "active_ceo" }, || { "node" }));
        let name = n
            .get("nickname")
            .or_else(|| n.get("displayName"))
            .or_else(|| n.get("machineName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(node_id)
            .to_string();
        let strip_host = |raw: &str| -> String {
            let clean = raw
                .split("://")
                .nth(1)
                .unwrap_or(raw)
                .split('/')
                .next()
                .unwrap_or(raw)
                .split(':')
                .next()
                .unwrap_or("")
                .trim();
            pipeline_runtime::operators::mux::mux2_owned(
                crate::micro_chips::endpoint_account::is_loopback_or_empty_host(clean),
                String::new(),
                clean.to_string(),
            )
        };
        let mut tailscale_host = n
            .get("tailscaleUrl")
            .or_else(|| n.get("tailscaleIp"))
            .and_then(Value::as_str)
            .map(strip_host)
            .unwrap_or_default();
        let mut lan_host = n
            .get("lanUrl")
            .or_else(|| n.get("lanIp"))
            .and_then(Value::as_str)
            .map(strip_host)
            .unwrap_or_default();
        let fallback_host = (tailscale_host.is_empty() && lan_host.is_empty())
            .then(|| {
                n.get("endpointUrl")
                    .and_then(Value::as_str)
                    .map(strip_host)
            })
            .flatten()
            .unwrap_or_default();
        let fallback_is_tailscale = fallback_host.starts_with("100.");
        let fallback_is_lan = !fallback_is_tailscale && !fallback_host.is_empty();
        tailscale_host = pipeline_runtime::operators::mux::mux2_owned(
            fallback_is_tailscale,
            fallback_host.clone(),
            tailscale_host,
        );
        lan_host = pipeline_runtime::operators::mux::mux2_owned(
            fallback_is_lan,
            fallback_host,
            lan_host,
        );
        let online = n.get("online").and_then(Value::as_bool).unwrap_or(true);

        when(is_self, || { on_some(n
                .get("powerMode")
                .and_then(|pm| pm.get("enabled"))
                .and_then(Value::as_bool), |pm_en| { store.remote_flags.low_power_mode = pm_en; });
            store.conn.connected_host_id = node_id.to_string();
            when(store.conn.account_handle == "本机守护进程" || store.conn.account_handle == "local", || { store.conn.account_handle = name.clone(); }); });

        let cpu_mem_label = mux_opt_lazy(
            n.get("metrics"),
            |m| {
                let cpu_pct = m
                    .get("cpuUsagePct")
                    .or_else(|| m.get("cpuPercent"))
                    .and_then(value_as_u64_rounded);
                let cores = m.get("cpuCores").and_then(Value::as_u64).unwrap_or(0);
                let mem_used = m
                    .get("memory")
                    .and_then(|mm| mm.get("usedBytes"))
                    .or_else(|| m.get("memoryUsedBytes"))
                    .and_then(Value::as_u64);
                let mem_total = m
                    .get("memory")
                    .and_then(|mm| mm.get("totalBytes"))
                    .or_else(|| m.get("memoryTotalBytes"))
                    .and_then(Value::as_u64);
                let cpu_part = mux_opt_lazy(
                    cpu_pct,
                    |pct| format!("CPU {pct}%"),
                    || {
                        mux2_lazy(
                            cores > 0,
                            || format!("{cores} 核"),
                            || "CPU 在线".to_string(),
                        )
                    },
                );
                let mem_pair = mem_used.zip(mem_total).filter(|(_, t)| *t > 0);
                mux_opt_lazy(
                    mem_pair,
                    |(u, t)| {
                        format!(
                            "{cpu_part} · {} / {} GB",
                            fmt_bytes_gb_int(u),
                            fmt_bytes_gb_int(t)
                        )
                    },
                    || cpu_part.clone(),
                )
            },
            || {
                mux2_lazy(
                    online,
                    || "在线就绪".to_string(),
                    || "离线".to_string(),
                )
            },
        );

        let pwr_on = n
            .get("powerMode")
            .and_then(|pm| pm.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let status_label = mux2_lazy(
            !online,
            || "离线".to_string(),
            || {
                mux2_lazy(
                    pwr_on,
                    || "低功耗节流".to_string(),
                    || "正常".to_string(),
                )
            },
        );

        let role_label = display_cluster_role_label(role);
        metric_rows.push(NodeMetricRow {
            host_id: node_id.to_string(),
            display_name: name.clone(),
            role_label: role_label.to_string(),
            cpu_mem_label: cpu_mem_label.clone(),
            status_label: status_label.clone(),
            online,
        });

        hosts.push(DiscoveredHostNode {
            host_id: node_id.to_string(),
            display_name: name,
            lease_role_label: role_label.to_string(),
            tailscale_host,
            lan_host,
            online,
            is_self,
        });

        on_some(
            store.node_registry.iter_mut().find(|r| r.node_id == node_id),
            |reg| {
                reg.cpu_mem_label = cpu_mem_label;
                reg.status_label = status_label;
                reg.online = online;
                reg.role_label = role_label.to_string();
            },
        );
    }

    store.hosts = hosts;
    store.node_metrics = metric_rows;
}

fn parse_provider_pool_entry(p: &Value) -> Option<ProviderPoolOption> {
    wire_dto::parse_provider_pool_entry(p)
}

pub(crate) fn hydrate_providers_config(store: &mut UiV2AppStore, val: &Value) {
    let apply_routing = store.provider_config_writes_in_flight == 0;
    wire_dto::hydrate_provider_config_pool(store, val);
    when(apply_routing, || {
        wire_dto::hydrate_provider_routing_config(store, val);
    });
    store.sync_active_provider_model_from_scope_preserving_picker();
}

pub(crate) fn hydrate_runtime_and_tasks(store: &mut UiV2AppStore, val: &Value) {
    let rt = wire_dto::parse_runtime_tasks_hydration(val);
    on_some(rt.context_window_tokens, |win| {
        store.provider_model.context_limit_tokens = u32::try_from(win).unwrap_or(262_144);
    });
    on_some(rt.busy_input_mode, |bm| { store.busy_input_mode = bm; });
    on_some(rt.sandbox_mode, |mode| {
        store.provider_model.turbo_enabled = mode.eq_ignore_ascii_case("turbo");
    });
    on_some(rt.global_paused, |paused| { store.remote_flags.global_paused = paused; });

    let def_prov = rt.default_provider.unwrap_or_default();
    let def_model = rt.default_model.unwrap_or_default();
    when(store.provider_config_writes_in_flight == 0, || {
        when(!def_prov.is_empty(), || { store.default_provider_id = def_prov.clone(); });
        when(!def_model.is_empty(), || { store.default_model_id = def_model.clone(); });
    });

    on_some(rt.providers, |provs| { let mut pool = Vec::new();
        for p in &provs {
            on_some(parse_provider_pool_entry(p), |opt| { pool.push(opt); });
        }
        when(!pool.is_empty() && store.provider_pool.is_empty(), || { store.provider_pool = pool; }); });
    store.sync_active_provider_model_from_scope_preserving_picker();

    on_some(rt.patrol_jobs, |pjobs| { hydrate_patrol_array(store, &pjobs); });
    on_some(rt.pending_timers, |timers| { hydrate_pending_timers(store, &timers); });

    hydrate_active_intakes(store, val);

    let has_tasks = rt.task_items.is_some();
    when(!has_tasks, || {
        let _proj_updated = hydrate_projection_runtime_statuses(store, val);
        recompute_project_task_counts(store);
    });
    when(has_tasks, || {
        let arr = rt.task_items.unwrap_or_default();
        let seq = rt.tasks_version;
        let applied = hydrate_task_slice(
            store,
            &arr,
            rt.is_active_slice,
            seq,
            rt.truncated_task_page,
        );
        // Apply authoritative projection AFTER task slice replacement so missing tasks' Busy
        // markers and `authoritative_projection` remain intact.
        let proj_updated = hydrate_projection_runtime_statuses(store, val);
        when(applied || proj_updated, || { recompute_project_task_counts(store); });
        store.reconcile_interactive_mode_from_live_tasks();
        let pending_agent = store.pending_submission.as_ref().map(|p| p.agent_key.clone());
        on_some(pending_agent, |pending_ak| {
            let has_live_for_ak = store
                .active_intakes
                .iter()
                .any(|i| i.agent_key == pending_ak)
                || store.sse_store.tasks().values().any(|t| {
                    !t.archived
                        && t.status.is_live()
                        && (t.agent_key.as_deref() == Some(pending_ak.as_str())
                            || t.current_owner.as_deref() == Some(pending_ak.as_str()))
                });
            when(has_live_for_ak, || { store.pending_submission = None; });
        });
        when(applied, || {
            let needs_detail_ids: Vec<String> = store
                .live_sync_enabled
                .then(|| find_top_live_task_ids_for_session(store, 4))
                .into_iter()
                .flatten()
                .filter(|tid| {
                    let snap_status = store.sse_store.tasks().get(tid).map(|s| s.status);
                    store.task_details.get(tid).is_none_or(|detail| {
                        snap_status
                            .is_some_and(|st| parse_task_status_str(&detail.status_label) != st)
                    })
                })
                .collect();
            needs_detail_ids.into_iter().for_each(|tid| {
                let enc_tid = urlencode_component(&tid);
                push_get_effect(
                    store,
                    &format!("live_journal:{tid}"),
                    &format!("api/tasks/{enc_tid}"),
                );
            });
        });
    });
}

/// Applies a task slice from an HTTP snapshot/status response to the authoritative store.
/// Returns `false` (and mutates nothing) when the response carries a stale `tasksVersion`.
fn hydrate_task_slice(
    store: &mut UiV2AppStore,
    arr: &[Value],
    is_active_slice: bool,
    seq: Option<u64>,
    truncated_task_page: bool,
) -> bool {
    // Stale HTTP watermarks (a slow-polled older snapshot landing after a newer SSE/HTTP update)
    // must never roll back task state or runtime telemetry.
    let stale = seq.is_some_and(|v| v < store.sse_store.last_tasks_version());
    pipeline_runtime::operators::mux::mux2_lazy(
        stale,
        (store, arr, is_active_slice, seq),
        |_| false,
        |(store, arr, is_active_slice, seq)| {
            let mut parsed = Vec::new();
            let mut next_task_rt = BTreeMap::new();
            for item in arr {
                on_some(extract_task_live_telemetry(item), |(tid, tele)| { merge_task_live_telemetry(store, tid, tele); });
                on_some(extract_task_runtime_status(item), |(tid, rt)| { next_task_rt.insert(tid, rt); });
                on_some(project_task_snapshot_value(item), |snap| { parsed.push(snap); });
            }
            store.live_tasks_hydrated = true;
            // A truncated page only carries runtime status for the tasks on that page; wiping the
            // whole map drops Idle/Offline markers for tasks beyond the page and flips them to busy.
            pipeline_runtime::operators::mux::mux2_lazy(
                truncated_task_page,
                (&mut *store, next_task_rt),
                |(st, task_rt)| {
                    for (tid, rt) in task_rt {
                        st.task_runtime_status.insert(tid, rt);
                    }
                },
                |(st, task_rt)| {
                    st.task_runtime_status = task_rt;
                },
            );
            pipeline_runtime::operators::mux::mux2_lazy(
                is_active_slice,
                (&mut *store, parsed),
                |(st, tasks)| st.sse_store.reconcile_active_tasks(seq, tasks),
                |(st, tasks)| {
                    pipeline_runtime::operators::mux::mux2_lazy(
                        truncated_task_page,
                        (st, tasks),
                        // `/api/runtime/status?includeTasks=true&limit=150` returns only the latest page.
                        // Wiping absent tasks drops older waiting tasks and makes pending-approval UI flicker
                        // between present and empty as concurrent snapshot/runtime responses land.
                        |(st, tasks)| st.sse_store.merge_tasks(seq, tasks),
                        |(st, tasks)| st.sse_store.replace_all_tasks(seq, tasks),
                    )
                },
            );
            true
        },
    )
}

pub(crate) fn hydrate_patrol_array(store: &mut UiV2AppStore, pjobs: &[Value]) {
    let jobs = wire_dto::parse_patrol_jobs(pjobs);
    let mut rows = Vec::new();
    let mut patrol_counts: BTreeMap<String, usize> = BTreeMap::new();
    for j in jobs {
        when(j.enabled, || {
            let entry = patrol_counts.entry(j.project_id.clone()).or_insert(0);
            *entry = entry.saturating_add(1);
        });
        let interval = j
            .interval_secs
            .map(|s| format!("{s}s"))
            .unwrap_or_else(|| "周期".to_string());
        let healthy = j.status != "failed" && j.status != "error";
        rows.push(PatrolStatusRow {
            job_id: j.job_id,
            title: format!("{} ({interval})", j.name),
            subtitle: j.status,
            dot: mux2_lazy(healthy, || { DotSemantic::Normal }, || { DotSemantic::Abnormal }),
        });
    }
    store.scheduled_patrol_counts_by_project = patrol_counts;
    rows.extend(
        store
            .patrol_items
            .drain(..)
            .filter(|r| r.job_id.is_none()),
    );
    store.patrol_items = rows;
}

pub(crate) fn hydrate_pending_timers(store: &mut UiV2AppStore, timers: &[Value]) {
    let mut timer_counts: BTreeMap<String, usize> = BTreeMap::new();
    for clean_pid in wire_dto::parse_pending_timer_projects(timers) {
        let entry = timer_counts.entry(clean_pid).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    store.scheduled_timer_counts_by_project = timer_counts;
}

pub(crate) fn hydrate_patrol_jobs(store: &mut UiV2AppStore, val: &Value) {
    let payload = wire_dto::parse_patrol_jobs_payload(val);
    on_some(payload.jobs, |arr| { hydrate_patrol_array(store, &arr); });
    when(payload.has_events, || { super::hydrate_extras::hydrate_patrol_events(store, val); });
}

fn ingest_single_approval_item(
    store: &mut UiV2AppStore,
    items: &mut Vec<ApprovalInboxItem>,
    it: &wire_dto::ApprovalItemHydration,
    default_ticket_id: &str,
    default_proj_id: &str,
    default_proj_name: &str,
    default_issued_by: &str,
    default_origin: &str,
) {
    let task_id = it.task_id.as_str();
    let snap_needs_human = store
        .sse_store
        .get_task(task_id)
        .map(|snap| !snap.archived && crate::ops::is_human_decision_required(snap));
    // TaskSnapshot (TASK_ATTENTION_CLASS_TABLE) is authoritative whenever it is loaded;
    // only fall back to the inbox item's own `requiresHuman` JSON when no snapshot exists.
    let needs_human = snap_needs_human.unwrap_or(!it.has_human_override);
    let skip = task_id.is_empty()
        || !needs_human
        || items.iter().any(|existing| existing.id == task_id);
    when(!skip, || {
        let ticket_id = it
            .ticket_id
            .clone()
            .unwrap_or_else(|| default_ticket_id.to_string());
        let proj_id = it
            .project_id
            .clone()
            .unwrap_or_else(|| default_proj_id.to_string());
        let proj_name = it.project_name.clone().unwrap_or_else(|| {
            mux2_lazy(
                !default_proj_name.is_empty() && default_proj_name != default_proj_id,
                || default_proj_name.to_string(),
                || {
                    store.project_display_name(
                        Some(&proj_id),
                        it.display_agent_key.as_deref(),
                    )
                },
            )
        });
        let issued_by = it
            .issued_by
            .clone()
            .unwrap_or_else(|| default_issued_by.to_string());
        let origin_initiator = it.origin_initiator.clone().unwrap_or_else(|| {
            mux2_lazy(!default_origin.is_empty(), || default_origin, || issued_by.as_str())
                .to_string()
        });
        let is_ceo_initiated = ha_types::is_global_project(&proj_id);
        let kind_lbl = it.kind_label.clone().unwrap_or_else(|| {
            mux2_lazy(
                it.raw_kind.eq_ignore_ascii_case("permission"),
                || "权限审批",
                || "待审批",
            )
            .to_string()
        });
        let reason = it
            .reason
            .clone()
            .or_else(|| it.title.clone())
            .unwrap_or_else(|| task_id.to_string());
        let title = it.title.clone().unwrap_or_else(|| reason.clone());
        let hint = it.requested_by_label.clone().unwrap_or_else(|| {
            mux2_lazy(
                !issued_by.is_empty(),
                || store.session_display_label(&issued_by),
                || "待人工裁决".to_string(),
            )
        });
        store.approval_extra_meta.insert(
            task_id.to_string(),
            crate::store::ApprovalExtraMeta {
                multi_select: it.multi_select,
                workspace_cwd: it.workspace_cwd.clone(),
            },
        );
        on_some(it.audit_advice.as_ref(), |adv| {
            when(!adv.advice.is_empty() || adv.status == "running", || {
                store.approval_audit_advice.insert(
                    task_id.to_string(),
                    crate::store::ApprovalAuditAdvice {
                        status: adv.status.clone(),
                        verdict: adv.verdict.clone(),
                        advice: adv.advice.clone(),
                    },
                );
            });
        });
        items.push(ApprovalInboxItem {
            id: task_id.to_string(),
            ticket_id,
            project_id: proj_id,
            project_name: proj_name,
            issued_by,
            origin_initiator,
            is_ceo_initiated,
            kind_tag: format!("[{kind_lbl}]"),
            title,
            reason,
            options: it.options.clone(),
            reviewer_hint: hint,
        });
    });
}

pub(crate) fn hydrate_approvals_inbox(store: &mut UiV2AppStore, val: &Value) {
    let payload = wire_dto::parse_approvals_inbox(val);
    let mut items = Vec::new();
    on_some(payload.tickets, |tickets| {
        for tkt in tickets {
            let wire_dto::ApprovalTicketHydration {
                ticket_id,
                project_id,
                project_name,
                issued_by,
                origin_initiator,
                items: sub_items,
            } = tkt;
            for it in sub_items {
                ingest_single_approval_item(
                    store,
                    &mut items,
                    &it,
                    &ticket_id,
                    &project_id,
                    &project_name,
                    &issued_by,
                    &origin_initiator,
                );
            }
        }
    });
    on_some(payload.flat_items, |flat_items| {
        for it in flat_items {
            ingest_single_approval_item(
                store,
                &mut items,
                &it,
                "LIVE",
                "global",
                "",
                "",
                "",
            );
        }
    });
    let prev_ids: std::collections::HashSet<String> =
        store.approval_items.iter().map(|it| it.id.clone()).collect();
    let prev_selected: std::collections::HashSet<String> =
        store.approval_selection.selected_ids().into_iter().collect();
    store.approval_selection.clear();
    for it in &items {
        let should_select = mux2_lazy(prev_ids.contains(&it.id), || { prev_selected.contains(&it.id) }, || { true });
        when(should_select, || { store.approval_selection.toggle(&it.id); });
    }
    store.approval_items = items;
    recompute_project_task_counts(store);
}
