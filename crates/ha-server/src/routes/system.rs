use crate::AppState;
use ha_runtime::OrchestrationGateway;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use super::api::compact_projected_task;

pub async fn health(State(st): State<AppState>) -> Json<Value> {
    let cluster = st.runtime.cluster_status();
    let node = crate::daemon::read_node_identity(st.runtime.data_root());
    Json(json!({
        "ok": true,
        "engine": "rust",
        "tasks": st.runtime.list_tasks(None).len(),
        "nodeId": node.as_ref().map(|n| n.node_id.clone()).unwrap_or(cluster.local_node_id),
        "role": cluster.role,
        "leaseEpoch": cluster.lease_epoch,
        "activeCeoNodeId": cluster.active_ceo_node_id,
    }))
}

/// Live code-generated single-source-of-truth approval, sandbox, and review authority matrix
/// (enriched with any active runtime policy table overrides).
pub async fn get_system_approval_matrix(State(st): State<AppState>) -> Json<Value> {
    let mut base = ha_operators::fsm::export_approval_authority_matrix_json();
    if let Some(obj) = base.as_object_mut() {
        obj.insert(
            "runtimeOverrides".into(),
            json!(st.runtime.get_runtime_policy_overrides()),
        );
    }
    Json(base)
}

/// Live executable SESE DAG wiring tables (JSON + Mermaid generated from the running tables).
pub async fn get_system_dag_tables() -> Json<Value> {
    Json(ha_operators::fsm::export_runtime_dag_tables_json())
}

/// Live Cross-Object Lifecycle Coupling Table (`Bug <-> Ticket <-> Task <-> Board`).
pub async fn get_system_coupling_table() -> Json<Value> {
    Json(ha_operators::fsm::export_cross_object_coupling_table_json())
}

/// Effective permission & approval policy table (compiled baseline + live runtime overrides).
pub async fn get_system_policy_table(State(st): State<AppState>) -> Json<Value> {
    let overrides = st.runtime.get_runtime_policy_overrides();
    Json(ha_operators::fsm::export_effective_policy_table_json(
        &overrides,
    ))
}

/// Dynamically updates and persists the live runtime permission/sandbox/approval policy table.
/// Fails closed on unknown roles/profiles or attempts to bypass `DestructiveCapability`.
pub async fn put_system_policy_table(
    State(st): State<AppState>,
    Json(ov): Json<ha_operators::fsm::RuntimePolicyTableOverride>,
) -> Response {
    match st
        .runtime
        .set_runtime_policy_overrides(ov, Some("runtime_api"))
    {
        Ok(saved) => (
            StatusCode::OK,
            Json(ha_operators::fsm::export_effective_policy_table_json(
                &saved,
            )),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// Dynamically updates a single project's ephemeral in-memory runtime permission policy override.
pub async fn put_project_policy_table(
    State(st): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(pov): Json<ha_operators::fsm::ProjectPolicyOverride>,
) -> Response {
    match st
        .runtime
        .set_project_policy_override(&project_id, pov, Some("runtime_project_api"))
    {
        Ok(saved) => (
            StatusCode::OK,
            Json(ha_operators::fsm::export_effective_policy_table_json(
                &saved,
            )),
        )
            .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// Resets all ephemeral in-memory runtime policy overrides back to the immutable compiled baseline.
pub async fn delete_system_policy_table(State(st): State<AppState>) -> Json<Value> {
    let reset = st
        .runtime
        .reset_runtime_policy_overrides(Some("runtime_api"));
    Json(ha_operators::fsm::export_effective_policy_table_json(&reset))
}

/// Returns the immutable Memory-Agent audit trail of runtime policy table overrides.
pub async fn get_system_policy_audit(State(st): State<AppState>) -> Json<Value> {
    let items = st.runtime.list_policy_mutation_audits(200);
    Json(json!({
        "ok": true,
        "ephemeralPolicyModel": true,
        "count": items.len(),
        "items": items,
    }))
}

pub async fn get_usage_stats(
    State(st): State<AppState>,
    Query(q): Query<ha_runtime::stats::UsageStatsQuery>,
) -> Json<Value> {
    let rt = std::sync::Arc::clone(&st.runtime);
    let res = tokio::task::spawn_blocking(move || rt.query_usage_stats(&q))
        .await
        .unwrap_or_else(|_| json!({ "ok": false, "error": "usage stats worker failed" }));
    Json(res)
}

pub async fn liveness(State(st): State<AppState>) -> Json<Value> {
    let mut v = st.runtime.runtime_status();
    let projection = st.runtime.authoritative_status_projection();
    if let Some(obj) = v.as_object_mut() {
        obj.remove("tasks");
        obj.insert("tasksVersion".into(), json!(projection.tasks_version));
        obj.insert("projection".into(), json!(projection));
    }
    Json(v)
}

#[derive(Deserialize, Default)]
pub struct StateSnapshotQuery {
    #[serde(rename = "sinceVersion")]
    since_version: Option<u64>,
    #[serde(rename = "activeLimit")]
    active_limit: Option<usize>,
}

/// Single-exit authoritative UI state endpoint (`GET /api/state/snapshot`).
/// Returns the backend-computed status projection (`global`, `projects`, `agents`) plus the
/// bounded active task slice and `tasksVersion`, short-circuiting with `unchanged: true` when
/// `sinceVersion` matches.
pub async fn get_state_snapshot(
    State(st): State<AppState>,
    Query(q): Query<StateSnapshotQuery>,
) -> Json<Value> {
    let tasks_version = st.runtime.tasks_version();
    if q.since_version == Some(tasks_version) {
        return Json(json!({
            "ok": true,
            "unchanged": true,
            "tasksVersion": tasks_version,
        }));
    }
    let rt = std::sync::Arc::clone(&st.runtime);
    let active_limit = q.active_limit.unwrap_or(150).clamp(1, 500);
    let body = tokio::task::spawn_blocking(move || {
        use ha_operators::fsm::board_fsm_op::{classify_board_lane, BoardLane};
        let projection = rt.authoritative_status_projection();
        let active_tasks: Vec<Value> = rt
            .list_tasks(None)
            .into_iter()
            .filter(|pt| {
                !matches!(
                    classify_board_lane(&pt.snapshot),
                    BoardLane::Completed | BoardLane::Archived
                )
            })
            .take(active_limit)
            .map(compact_projected_task)
            .collect();
        let active_intakes = rt.active_intakes_list();
        json!({
            "ok": true,
            "unchanged": false,
            "tasksVersion": projection.tasks_version,
            "projection": projection,
            "activeTasks": active_tasks,
            "activeIntakes": active_intakes,
        })
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "state snapshot failed" }));
    Json(body)
}

#[derive(Deserialize, Default)]
pub struct RuntimeStatusQuery {
    #[serde(rename = "includeTasks")]
    include_tasks: Option<bool>,
    #[serde(rename = "statusGroup")]
    status_group: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

pub async fn runtime_status(
    State(st): State<AppState>,
    Query(q): Query<RuntimeStatusQuery>,
) -> Json<Value> {
    use ha_operators::fsm::board_fsm_op::{classify_board_lane, BoardLane};
    let mut v = st.runtime.runtime_status();
    let include_tasks = q.include_tasks.unwrap_or(true);
    let tasks_version = st.runtime.tasks_version();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("tasksVersion".into(), json!(tasks_version));
        if include_tasks {
            let group = q.status_group.as_deref().map(|s| s.trim().to_ascii_lowercase());
            let offset = q.offset.unwrap_or(0);
            let filtered: Vec<_> = st
                .runtime
                .list_tasks(None)
                .into_iter()
                .filter(|pt| match group.as_deref() {
                    Some("active") => !matches!(
                        classify_board_lane(&pt.snapshot),
                        BoardLane::Completed | BoardLane::Archived
                    ),
                    Some("completed") => {
                        matches!(classify_board_lane(&pt.snapshot), BoardLane::Completed)
                    }
                    _ => true,
                })
                .collect();
            let total = filtered.len();
            let iter = filtered.into_iter().skip(offset);
            let compact: Vec<Value> = match q.limit {
                Some(lim) => iter.take(lim).map(compact_projected_task).collect(),
                None => iter.map(compact_projected_task).collect(),
            };
            let has_more = offset.saturating_add(compact.len()) < total;
            obj.insert("tasks".into(), Value::Array(compact));
            obj.insert("tasksTotal".into(), json!(total));
            obj.insert("tasksHasMore".into(), json!(has_more));
        } else {
            obj.remove("tasks");
        }
    }
    Json(v)
}

fn export_role_visibility_schema_json() -> Value {
    use ha_types::ConsoleAgentRole;
    let roles = [
        ("ceo", ConsoleAgentRole::Ceo),
        ("explicit", ConsoleAgentRole::Explicit),
        ("implicit", ConsoleAgentRole::Implicit),
        ("memory", ConsoleAgentRole::Memory),
        ("patrol", ConsoleAgentRole::Patrol),
        ("auditor", ConsoleAgentRole::Auditor),
    ];
    let mut map = serde_json::Map::new();
    for (name, role) in roles {
        let vis = ha_operators::fsm::lookup_scope_visibility(role);
        map.insert(
            name.to_string(),
            json!({
                "canSeeForeignProjects": vis.can_see_foreign_projects,
                "canRouteCrossProject": vis.can_route_cross_project,
                "canQueryForeignProjectScope": vis.can_query_foreign_project_scope,
                "crossProjectCoordPolicy": vis.cross_project_coord_policy,
            }),
        );
    }
    Value::Object(map)
}

fn enrich_workspace_agent_scopes(reg: &mut Value) {
    fn enrich_projects(projects: Option<&mut Vec<Value>>) {
        let Some(projects) = projects else { return };
        for proj in projects {
            let proj_id = proj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let Some(agents) = proj.get_mut("agents").and_then(Value::as_array_mut) else {
                continue;
            };
            for agent in agents {
                let key_str = agent.get("key").and_then(Value::as_str).unwrap_or("");
                let role = agent
                    .get("role")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<ha_types::ConsoleAgentRole>(v).ok())
                    .unwrap_or_else(|| ha_types::ConsoleAgentRole::from_agent_key(key_str));
                let vis = ha_operators::fsm::lookup_scope_visibility(role);
                let design_query_project_id = if vis.can_query_foreign_project_scope {
                    String::new()
                } else {
                    proj_id.clone()
                };
                if let Some(obj) = agent.as_object_mut() {
                    obj.insert("canSeeForeignProjects".into(), json!(vis.can_see_foreign_projects));
                    obj.insert(
                        "canQueryForeignProjectScope".into(),
                        json!(vis.can_query_foreign_project_scope),
                    );
                    obj.insert("designQueryProjectId".into(), json!(design_query_project_id));
                }
            }
        }
    }

    enrich_projects(reg.get_mut("globalProjects").and_then(Value::as_array_mut));
    if let Some(workspaces) = reg.get_mut("workspaces").and_then(Value::as_array_mut) {
        for ws in workspaces {
            enrich_projects(ws.get_mut("projects").and_then(Value::as_array_mut));
        }
    }
}

pub fn build_system_ui_schema_value() -> Value {
    let mut base = json!({
        "ok": true,
        "schemaVersion": 1,
        "operationContractCount": ha_config::OPERATION_CONTRACT_TABLE.len(),
        "resourceOperations": super::resource_op::export_resource_op_routes_json(),
        "resourceQueries": super::query_table::export_resource_query_routes_json(),
        "runtimeEvents": ha_config::export_runtime_events_json(),
        "shellGrammar": ha_operators::tool_ops::export_shell_grammar_schema_json(),
        "roleVisibility": export_role_visibility_schema_json(),
        "providerDefaults": {
            "firstResponseTimeoutMs": ha_config::DEFAULT_FIRST_RESPONSE_TIMEOUT_MS,
        },
    });
    let status_schema = ha_operators::status_projection_op::export_ui_status_schema_json();
    let pc_schema = ha_operators::project_center_op::export_project_center_ui_schema_json();
    if let Some(dst) = base.as_object_mut() {
        if let Some(src) = status_schema.as_object() {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        if let Some(src) = pc_schema.as_object() {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
    base
}

/// Single-source backend UI projection schema (`GET /api/system/ui-schema`).
/// Exports status metadata and slice contracts directly from `ha-operators::status_projection_op`
/// static tables so frontend `op-table.js` hydrates from one authoritative source instead of drifting.
pub async fn get_system_ui_schema() -> Json<Value> {
    Json(build_system_ui_schema_value())
}

pub async fn get_workspaces(State(st): State<AppState>) -> Json<Value> {
    let mut payload = json!(st.runtime.list_workspaces());
    enrich_workspace_agent_scopes(&mut payload);
    Json(payload)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorkspaceBody {
    #[serde(default)]
    name: String,
    cwd: String,
    #[serde(default)]
    machine_id: Option<String>,
    #[serde(default)]
    machine_name: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    project_name: Option<String>,
    #[serde(default)]
    create_if_missing: bool,
}

pub async fn post_workspace(State(st): State<AppState>, Json(body): Json<CreateWorkspaceBody>) -> Response {
    let cwd = body.cwd.trim();
    if cwd.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "workspace cwd is required" })),
        )
            .into_response();
    }
    let has_sync_fields = body.workspace_id.is_some()
        || body.project_id.is_some()
        || body.project_name.is_some()
        || body.create_if_missing;
    if body.machine_id.is_none() && has_sync_fields {
        match st.runtime.upsert_synced_workspace(
            body.workspace_id.as_deref(),
            &body.name,
            cwd,
            body.project_id.as_deref(),
            body.project_name.as_deref(),
            body.create_if_missing,
        ) {
            Ok(ws) => return Json(json!({ "workspace": ws })).into_response(),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response();
            }
        }
    }
    let ws = st
        .runtime
        .create_workspace_with_machine(&body.name, cwd, body.machine_id, body.machine_name);
    st.runtime.broadcast_update(
        "workspaces.updated",
        json!({ "workspaceId": ws.id, "machineId": ws.machine_id }),
    );
    Json(json!({ "workspace": ws })).into_response()
}

#[derive(Deserialize)]
pub struct UpdateWorkspaceBody {
    name: Option<String>,
    cwd: Option<String>,
}

pub async fn patch_workspace(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<UpdateWorkspaceBody>,
) -> Response {
    match st
        .runtime
        .update_workspace(&id, body.name.as_deref(), body.cwd.as_deref())
    {
        Ok(ws) => Json(json!({ "workspace": ws })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn delete_workspace(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.delete_workspace(&id) {
        Ok(()) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize, Default)]
pub struct CreateProjectBody {
    #[serde(default)]
    name: String,
}

pub async fn post_workspace_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<CreateProjectBody>,
) -> Response {
    match st.runtime.create_project(&id, &body.name) {
        Ok(p) => Json(json!(p)).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProjectBody {
    name: Option<String>,
    cwd: Option<String>,
    auto_audit_enabled: Option<bool>,
    auto_audit_bug_threshold: Option<usize>,
    auto_dispatch_bugs_enabled: Option<bool>,
    auto_dispatch_idle_threshold: Option<usize>,
    auto_dispatch_cooldown_secs: Option<u64>,
}

pub async fn patch_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<UpdateProjectBody>,
) -> Response {
    let was_enabled = st
        .runtime
        .get_auto_dispatch_status_map()
        .get(&id)
        .and_then(|v| v.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    match st.runtime.update_project_with_automation(
        &id,
        body.name.as_deref(),
        body.cwd.as_deref(),
        body.auto_audit_enabled,
        body.auto_audit_bug_threshold,
        body.auto_dispatch_bugs_enabled,
        body.auto_dispatch_idle_threshold,
        body.auto_dispatch_cooldown_secs,
    ) {
        Ok(p) => {
            if p.auto_dispatch_bugs_enabled {
                if !was_enabled {
                    st.runtime.clear_auto_dispatch_cooldown(&id);
                }
                let rt_bg = std::sync::Arc::clone(&st.runtime);
                tokio::spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        rt_bg.evaluate_project_automations()
                    })
                    .await;
                });
            }
            let auto_status = st.runtime.get_auto_dispatch_status_map();
            Json(json!({
                "ok": true,
                "project": p,
                "autoDispatchStatus": auto_status.get(&id).cloned().unwrap_or(Value::Null),
            }))
            .into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn delete_project(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.runtime.delete_project(&id) {
        Ok(()) => Json(json!({ "deleted": true, "id": id })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub(super) fn resolve_doc_path_in_workspaces(
    st: &AppState,
    raw_path: &str,
    hint_cwd: Option<&str>,
) -> Option<std::path::PathBuf> {
    let trimmed = raw_path
        .trim()
        .trim_matches('`')
        .trim_matches('"')
        .trim_matches('\'');
    let trimmed = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    if trimmed.is_empty() {
        return None;
    }
    // Strip optional #L10-L20 anchor or :line / :line-line suffix (e.g. docs/foo.md:65 or foo.rs#L10-L20)
    let without_hash = trimmed
        .split_once('#')
        .map(|(left, _)| left)
        .unwrap_or(trimmed);
    let clean = without_hash
        .split_once(':')
        .and_then(|(left, right)| {
            if !left.is_empty()
                && right
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-' || c == 'L' || c == '#')
            {
                Some(left)
            } else {
                None
            }
        })
        .unwrap_or(without_hash);
    let expanded = if let Some(rest) = clean.strip_prefix("~/") {
        std::env::var("HOME")
            .map(|h| std::path::PathBuf::from(h).join(rest))
            .unwrap_or_else(|_| std::path::PathBuf::from(clean))
    } else {
        std::path::PathBuf::from(clean)
    };
    if expanded.is_absolute() && expanded.is_file() {
        return Some(expanded);
    }
    if let Some(cwd) = hint_cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let cand = std::path::PathBuf::from(cwd).join(&expanded);
        if cand.is_file() {
            return Some(cand);
        }
    }
    let ws_snap = st.runtime.list_workspaces();
    for w in &ws_snap.workspaces {
        if !w.cwd.trim().is_empty() {
            let cand = std::path::PathBuf::from(&w.cwd).join(&expanded);
            if cand.is_file() {
                return Some(cand);
            }
        }
        for p in &w.projects {
            if !p.cwd.trim().is_empty() {
                let cand = std::path::PathBuf::from(&p.cwd).join(&expanded);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    for p in &ws_snap.global_projects {
        if !p.cwd.trim().is_empty() {
            let cand = std::path::PathBuf::from(&p.cwd).join(&expanded);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub async fn get_agent_paths(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
) -> Json<Value> {
    let view = st.runtime.resolve_effective_permission_view(
        Some(&key),
        None,
        None,
        None,
        false,
        &[],
        &[],
    );
    Json(json!({
        "ok": true,
        "primaryPath": view.primary_path,
        "allowedPaths": view.registered_allowed_paths,
        "linkedGitWorktrees": view.linked_git_worktrees,
        "effectiveAllowedPaths": view.effective_allowed_paths,
        "sandboxMode": view.sandbox_mode,
        "turboOutsideWorkspaceWriteAllowed": view.turbo_outside_workspace_write_allowed,
    }))
}

pub async fn get_safety_guard(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "config": st.runtime.get_safety_guard(),
        "defaults": ha_types::SafetyGuardConfig::default(),
    }))
}

pub async fn put_safety_guard(
    State(st): State<AppState>,
    Json(cfg): Json<ha_types::SafetyGuardConfig>,
) -> Response {
    match st.runtime.set_safety_guard(cfg) {
        Ok(saved) => Json(json!({ "ok": true, "config": saved })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}

pub async fn get_system_metrics(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_system_metrics_report().await)
}

pub async fn put_system_power_mode(
    State(st): State<AppState>,
    Json(cfg): Json<ha_operators::system_metrics_op::PowerModeConfig>,
) -> Response {
    match st.runtime.update_power_mode(cfg) {
        Ok((power_mode, throttle)) => Json(json!({
            "ok": true,
            "powerMode": power_mode,
            "throttle": throttle,
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_ui_schema_derives_from_single_source_operator_tables() {
        let v = build_system_ui_schema_value();
        assert_eq!(v["ok"], true);
        assert_eq!(v["taskStatuses"]["created"]["queued"], false);
        assert_eq!(v["taskStatuses"]["queued"]["queued"], true);
        assert_eq!(v["memoryStatuses"]["pending"]["badgeCls"], "is-waiting");
        assert!(v["resourceOperations"].is_array());
        assert!(v["resourceQueries"].is_array());
        assert!(v["sliceContracts"]["tasks"]["endpoint"].is_string());
        assert_eq!(v["projectCenterTabs"].as_array().map(|a| a.len()), Some(9));
        assert_eq!(v["projectCenterTabs"][0]["id"], "overview");
        assert!(v["memberBusinessStatuses"]["waiting_dependency"].is_object());
        assert!(v["memberRuntimeStatuses"]["released"].is_object());
    }
}

