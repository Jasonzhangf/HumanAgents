use super::api::compact_projected_task;
use super::api_error;
use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ha_runtime::EffectivePermissionInput;
use serde::Deserialize;
use serde_json::{json, Value};

static NODE_IDENTITY_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, Option<String>>>,
> = std::sync::OnceLock::new();

fn cached_node_identity_id(data_root: &std::path::Path) -> Option<String> {
    let cache = NODE_IDENTITY_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(data_root) {
            return hit.clone();
        }
    }
    let loaded = crate::daemon::read_node_identity(data_root).map(|n| n.node_id);
    if let Ok(mut guard) = cache.lock() {
        guard.insert(data_root.to_path_buf(), loaded.clone());
    }
    loaded
}

pub async fn health(State(st): State<AppState>) -> Json<Value> {
    let rt = std::sync::Arc::clone(&st.runtime);
    let body = tokio::task::spawn_blocking(move || {
        let cluster = rt.cluster_status();
        let node_id = cached_node_identity_id(rt.data_root()).unwrap_or(cluster.local_node_id);
        let task_count = rt.non_archived_task_count();
        let boot_ready = rt.is_boot_recovery_ready();
        json!({
            "ok": true,
            "engine": "rust",
            "bootReady": boot_ready,
            "booting": !boot_ready,
            "tasks": task_count,
            "nodeId": node_id,
            "role": cluster.role,
            "leaseEpoch": cluster.lease_epoch,
            "activeCeoNodeId": cluster.active_ceo_node_id,
            "restartingFreeze": rt.is_restarting_freeze(),
        })
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "health check worker failed" }));
    Json(body)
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
    let rt = std::sync::Arc::clone(&st.runtime);
    let body = tokio::task::spawn_blocking(move || {
        let mut v = rt.runtime_status_without_tasks();
        let projection = rt.authoritative_status_projection();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("tasksVersion".into(), json!(projection.tasks_version()));
            obj.insert("projection".into(), json!(projection));
        }
        v
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "liveness projection failed" }));
    Json(body)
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
    let boot_ready = st.runtime.is_boot_recovery_ready();
    if q.since_version == Some(tasks_version) {
        return Json(json!({
            "ok": true,
            "unchanged": true,
            "bootReady": boot_ready,
            "booting": !boot_ready,
            "tasksVersion": tasks_version,
        }));
    }
    let rt = std::sync::Arc::clone(&st.runtime);
    let active_limit = q.active_limit.unwrap_or(150).clamp(1, 500);
    let body = tokio::task::spawn_blocking(move || {
        let boot_ready = rt.is_boot_recovery_ready();
        let projection = rt.authoritative_status_projection();
        let (sliced, _, _) = rt.list_tasks_sliced(None, Some("active"), 0, Some(active_limit));
        let active_tasks: Vec<Value> = sliced.into_iter().map(compact_projected_task).collect();
        let active_intakes = rt.active_intakes_list();
        json!({
            "ok": true,
            "unchanged": false,
            "bootReady": boot_ready,
            "booting": !boot_ready,
            "tasksVersion": projection.tasks_version(),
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
    let include_tasks = q.include_tasks.unwrap_or(true);
    let rt = std::sync::Arc::clone(&st.runtime);
    let status_group = q.status_group;
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit;
    let body = tokio::task::spawn_blocking(move || {
        let mut v = rt.runtime_status_without_tasks();
        let projection = rt.authoritative_status_projection();
        let tasks_version = projection.tasks_version();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("tasksVersion".into(), json!(tasks_version));
            obj.insert("projection".into(), json!(projection));
            if include_tasks {
                let (sliced, total, has_more) =
                    rt.list_tasks_sliced(None, status_group.as_deref(), offset, limit);
                let compact: Vec<Value> = sliced.into_iter().map(compact_projected_task).collect();
                obj.insert("tasks".into(), Value::Array(compact));
                obj.insert("tasksTotal".into(), json!(total));
                obj.insert("tasksHasMore".into(), json!(has_more));
            } else {
                obj.remove("tasks");
            }
        }
        v
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "runtime status failed" }));
    Json(body)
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
    let mut operation_registry = ha_config::export_operation_registry_json();
    if let Some(obj) = operation_registry.as_object_mut() {
        obj.insert(
            "httpGatewayRoutes".to_string(),
            json!(crate::HTTP_PROTOCOL_ROUTE_TABLE.iter().map(|r| json!({
                "path": r.0,
                "guard": ha_config::http_gateway_route_guard(r.0),
            })).collect::<Vec<_>>()),
        );
        obj.insert(
            "cliCommands".to_string(),
            json!(crate::cli_client::CLI_CLIENT_COMMAND_TABLE.iter().map(|r| json!({
                "command": r.command,
                "aliases": r.aliases,
                "targetEndpoint": r.target_endpoint,
            })).collect::<Vec<_>>()),
        );
        obj.insert(
            "cliBugOps".to_string(),
            json!(crate::cli_client::CLI_BUG_OP_ROUTE_TABLE.iter().map(|r| json!({
                "subcommand": r.subcommand,
                "aliases": r.aliases,
                "targetEndpoint": r.target_endpoint,
            })).collect::<Vec<_>>()),
        );
    }
    let mut base = json!({
        "ok": true,
        "schemaVersion": 1,
        "operationRegistry": operation_registry,
        "resourceQueries": super::query_table::export_resource_query_routes_json(),
        "ontology": ha_config::export_ontology_schema_json(),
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
        let mut session_policies = serde_json::Map::new();
        for row in ha_types::CHAT_SESSION_ROLE_POLICY_TABLE {
            session_policies.insert(
                row.role_segment.to_string(),
                serde_json::to_value(row).unwrap_or(Value::Null),
            );
        }
        dst.insert("sessionPolicies".into(), Value::Object(session_policies));
    }
    base
}

/// Single-source backend UI projection schema (`GET /api/system/ui-schema`).
/// Exports status metadata and slice contracts directly from `ha-operators::status_projection_op`
/// static tables so frontend `op-table.js` hydrates from one authoritative source instead of drifting.
pub async fn get_system_ui_schema() -> Json<Value> {
    Json(build_system_ui_schema_value())
}

fn strip_workspace_project_ledgers(payload: &mut Value) {
    fn strip_projects(projects: Option<&mut Vec<Value>>) {
        let Some(projects) = projects else { return };
        for proj in projects {
            if let Some(obj) = proj.as_object_mut() {
                obj.insert("tickets".into(), json!([]));
                obj.insert("bugs".into(), json!([]));
            }
        }
    }
    strip_projects(payload.get_mut("globalProjects").and_then(Value::as_array_mut));
    if let Some(workspaces) = payload.get_mut("workspaces").and_then(Value::as_array_mut) {
        for ws in workspaces {
            strip_projects(ws.get_mut("projects").and_then(Value::as_array_mut));
        }
    }
}

pub async fn get_workspaces(State(st): State<AppState>) -> Json<Value> {
    let mut payload = json!(st.runtime.list_workspaces());
    enrich_workspace_agent_scopes(&mut payload);
    strip_workspace_project_ledgers(&mut payload);
    Json(payload)
}

pub async fn get_agent_paths(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
) -> Json<Value> {
    let view = st
        .runtime
        .resolve_effective_permission_view(EffectivePermissionInput {
            agent_key: Some(&key),
            project_id: None,
            workspace_cwd_override: None,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            approved_extra_paths: &[],
        });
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
        Err(e) => api_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

fn android_storage_policy_path(data_root: &std::path::Path) -> std::path::PathBuf {
    data_root.join(ha_operators::android_storage_policy_op::ANDROID_STORAGE_POLICY_FILENAME)
}

fn serialize_android_storage_policy_view(
    cfg: &ha_operators::android_storage_policy_op::AndroidStoragePolicyConfig,
) -> Value {
    json!({
        "externalReadOnlyByDefault": cfg.external_read_only_by_default,
        "readOnlyByDefault": cfg.external_read_only_by_default,
        "rootEnabled": cfg.root_enabled,
        "writableAllowlist": cfg.writable_allowlist,
        "mountedFolders": cfg.mounted_folders,
    })
}

fn probe_android_external_storage_access() -> (bool, bool) {
    #[cfg(target_os = "android")]
    {
        let root_ok = std::fs::read_dir(
            ha_operators::android_storage_policy_op::ANDROID_EXTERNAL_STORAGE_ROOT,
        )
        .is_ok();
        let dl_ok = std::fs::read_dir(format!(
            "{}/Download",
            ha_operators::android_storage_policy_op::ANDROID_EXTERNAL_STORAGE_ROOT
        ))
        .is_ok();
        (root_ok || dl_ok, dl_ok)
    }
    #[cfg(not(target_os = "android"))]
    {
        (false, false)
    }
}

pub async fn get_android_storage_policy(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Err(resp) = super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        return resp;
    }
    let path = android_storage_policy_path(st.runtime.data_root());
    let config = match std::fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<
            ha_operators::android_storage_policy_op::AndroidStoragePolicyConfig,
        >(&raw)
        {
            Ok(cfg) => cfg,
            Err(err) => {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("failed to parse {}: {err}", path.display()),
                );
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            ha_operators::android_storage_policy_op::AndroidStoragePolicyConfig::default()
        }
        Err(err) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to read {}: {err}", path.display()),
            );
        }
    };
    let defaults = ha_operators::android_storage_policy_op::AndroidStoragePolicyConfig::default();
    let (permission_granted, download_readable) = probe_android_external_storage_access();
    Json(json!({
        "ok": true,
        "policyPath": path.display().to_string(),
        "permissionGranted": permission_granted,
        "downloadReadable": download_readable,
        "config": serialize_android_storage_policy_view(&config),
        "defaults": serialize_android_storage_policy_view(&defaults),
    }))
    .into_response()
}

pub async fn put_android_storage_policy(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(raw_body): Json<Value>,
) -> Response {
    if let Err(resp) = super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        return resp;
    }
    let path = android_storage_policy_path(st.runtime.data_root());
    let has_mounted_folders = raw_body
        .as_object()
        .is_some_and(|obj| obj.contains_key("mountedFolders") || obj.contains_key("mounted_folders"));
    let mut cfg: ha_operators::android_storage_policy_op::AndroidStoragePolicyConfig =
        match serde_json::from_value(raw_body) {
            Ok(c) => c,
            Err(err) => return api_error(StatusCode::BAD_REQUEST, format!("invalid storage policy: {err}")),
        };
    if !has_mounted_folders {
        if let Ok(existing_raw) = std::fs::read_to_string(&path) {
            if let Ok(existing_cfg) = serde_json::from_str::<
                ha_operators::android_storage_policy_op::AndroidStoragePolicyConfig,
            >(&existing_raw)
            {
                cfg.mounted_folders = existing_cfg.mounted_folders;
            }
        }
    }
    let validated = match ha_operators::android_storage_policy_op::validate_android_storage_policy_config(&cfg) {
        Ok(v) => v,
        Err(err) => return api_error(StatusCode::BAD_REQUEST, err),
    };
    let body = match serde_json::to_string_pretty(&validated) {
        Ok(b) => b,
        Err(err) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    if let Err(err) = ha_types::atomic_write_str(&path, &body) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to write {}: {err}", path.display()),
        );
    }
    let config_view = serialize_android_storage_policy_view(&validated);
    st.runtime.broadcast_update(
        "android.storage_policy.updated",
        json!({ "config": config_view }),
    );
    let (permission_granted, download_readable) = probe_android_external_storage_access();
    Json(json!({
        "ok": true,
        "policyPath": path.display().to_string(),
        "permissionGranted": permission_granted,
        "downloadReadable": download_readable,
        "config": config_view,
    }))
    .into_response()
}

fn peer_sync_result(
    st: &AppState,
    connect_info: &super::patrol_cluster::OptionalPeerConnectInfo,
    headers: &axum::http::HeaderMap,
    err_status: StatusCode,
    op: impl FnOnce(&AppState) -> Result<Value, String>,
) -> Response {
    if let Err(resp) =
        super::patrol_cluster::verify_inbound_peer_auth(st, connect_info.as_ref(), headers)
    {
        return resp;
    }
    match op(st) {
        Ok(val) => Json(val).into_response(),
        Err(err) => api_error(err_status, err),
    }
}

fn status_code_json_response(status_code: u16, val: Value) -> Response {
    let code = StatusCode::from_u16(status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(val)).into_response()
}

pub async fn get_mobile_device_security(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
) -> Response {
    peer_sync_result(
        &st,
        &connect_info,
        &headers,
        StatusCode::INTERNAL_SERVER_ERROR,
        |s| s.runtime.get_mobile_device_security(),
    )
}

pub async fn put_mobile_device_security(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
    Json(cfg): Json<ha_operators::mobile_device_op::MobileDeviceSecurityConfig>,
) -> Response {
    peer_sync_result(&st, &connect_info, &headers, StatusCode::BAD_REQUEST, |s| {
        s.runtime.put_mobile_device_security(cfg)
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidSandboxToggleBody {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidSandboxExecBody {
    pub command: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub write_paths: Vec<String>,
    #[serde(default)]
    pub require_proot: bool,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

pub async fn get_android_sandbox_status(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let auth_method = match super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    match st.runtime.proot_sandbox_status() {
        Ok(status) => {
            let mut val = json!(status);
            if let Some(obj) = val.as_object_mut() {
                obj.insert("ok".into(), json!(true));
                obj.insert("authMethod".into(), json!(auth_method));
            }
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

pub async fn post_android_sandbox_toggle(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AndroidSandboxToggleBody>,
) -> Response {
    let auth_method = match super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    match st.runtime.proot_sandbox_toggle(body.enabled) {
        Ok(status) => {
            let mut val = json!(status);
            if let Some(obj) = val.as_object_mut() {
                obj.insert("ok".into(), json!(true));
                obj.insert("authMethod".into(), json!(auth_method));
            }
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

pub async fn post_android_sandbox_exec(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AndroidSandboxExecBody>,
) -> Response {
    let auth_method = match super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let (status_code, mut val) = st
        .runtime
        .proot_sandbox_exec(
            &body.command,
            body.cwd.as_deref(),
            &body.write_paths,
            body.require_proot,
            body.timeout_secs,
        )
        .await;
    if let Some(obj) = val.as_object_mut() {
        obj.entry("authMethod".to_string())
            .or_insert_with(|| json!(auth_method));
    }
    let code = StatusCode::from_u16(status_code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (code, Json(val)).into_response()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidSandboxMirrorBody {
    pub mirror: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidSandboxResetBody {
    #[serde(default = "default_true_flag")]
    pub keep_workspace: bool,
}

fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidStorageListBody {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidStorageReadBody {
    pub path: String,
    #[serde(default = "default_read_max_bytes")]
    pub max_bytes: usize,
}

fn default_read_max_bytes() -> usize {
    64 * 1024
}

pub async fn get_android_storage_usage(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
) -> Response {
    peer_sync_result(
        &st,
        &connect_info,
        &headers,
        StatusCode::INTERNAL_SERVER_ERROR,
        |s| s.runtime.android_storage_usage(),
    )
}

pub async fn post_android_storage_list(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
    Json(body): Json<AndroidStorageListBody>,
) -> Response {
    if let Err(resp) =
        super::patrol_cluster::verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers)
    {
        return resp;
    }
    let (code, val) = st.runtime.android_storage_list(&body.path);
    status_code_json_response(code, val)
}

pub async fn post_android_storage_read(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
    Json(body): Json<AndroidStorageReadBody>,
) -> Response {
    if let Err(resp) =
        super::patrol_cluster::verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers)
    {
        return resp;
    }
    let (code, val) = st.runtime.android_storage_read(&body.path, body.max_bytes);
    status_code_json_response(code, val)
}

pub async fn post_android_storage_cleanup(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
) -> Response {
    peer_sync_result(
        &st,
        &connect_info,
        &headers,
        StatusCode::INTERNAL_SERVER_ERROR,
        |s| s.runtime.android_storage_cleanup(),
    )
}

pub async fn post_android_sandbox_mirror(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AndroidSandboxMirrorBody>,
) -> Response {
    let auth_method = match super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    match st.runtime.proot_sandbox_set_mirror(&body.mirror) {
        Ok(status) => {
            let mut val = json!(status);
            if let Some(obj) = val.as_object_mut() {
                obj.insert("ok".into(), json!(true));
                obj.insert("authMethod".into(), json!(auth_method));
            }
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

pub async fn post_android_sandbox_reset(
    State(st): State<AppState>,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<AndroidSandboxResetBody>,
) -> Response {
    let auth_method = match super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    match st.runtime.proot_sandbox_reset(body.keep_workspace) {
        Ok(mut val) => {
            if let Some(obj) = val.as_object_mut() {
                obj.entry("authMethod".to_string())
                    .or_insert_with(|| json!(auth_method));
            }
            Json(val).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidBrowserSearchBody {
    pub query: String,
    #[serde(default)]
    pub engine: Option<String>,
    #[serde(default)]
    pub max_results: Option<usize>,
}

pub async fn get_android_a11y_status(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
) -> Response {
    let auth_method = match super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let (code, val) = st.runtime.android_a11y_status().await;
    super::patrol_cluster::vscreen_http_response(code, val, auth_method)
}

pub async fn post_android_a11y_action(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth_method = match super::patrol_cluster::verify_inbound_peer_auth(
        &st,
        connect_info.as_ref(),
        &headers,
    ) {
        Ok(method) => method,
        Err(resp) => return resp,
    };
    let (code, val) = st
        .runtime
        .android_a11y_action(body, auth_method != "loopback")
        .await;
    super::patrol_cluster::vscreen_http_response(code, val, auth_method)
}

pub async fn get_android_browser_status(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Err(resp) =
        super::patrol_cluster::verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers)
    {
        return resp;
    }
    let (code, val) = st.runtime.android_browser_status().await;
    status_code_json_response(code, val)
}

pub async fn post_android_browser_op(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(resp) =
        super::patrol_cluster::verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers)
    {
        return resp;
    }
    let (code, val) = st.runtime.android_browser_op(&body).await;
    status_code_json_response(code, val)
}

pub async fn post_android_browser_search(
    State(st): State<AppState>,
    connect_info: super::patrol_cluster::OptionalPeerConnectInfo,
    headers: axum::http::HeaderMap,
    Json(body): Json<AndroidBrowserSearchBody>,
) -> Response {
    if let Err(resp) =
        super::patrol_cluster::verify_inbound_peer_auth(&st, connect_info.as_ref(), &headers)
    {
        return resp;
    }
    let (code, val) = st
        .runtime
        .android_browser_search(&body.query, body.engine.as_deref(), body.max_results)
        .await;
    status_code_json_response(code, val)
}

pub async fn get_system_metrics(State(st): State<AppState>) -> Json<Value> {
    Json(st.runtime.get_system_metrics_report().await)
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BackfillThreeTierRequest {
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

/// Batch-audits and backfills legacy/incomplete checkpoints lacking the 3-tier structure
/// (`title` / `summary` / `detail`) for a single task or all active runtime tasks.
pub async fn post_backfill_three_tier_checkpoints(
    State(st): State<AppState>,
    body: Option<Json<BackfillThreeTierRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    if let Some(tid) = req
        .task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match st
            .runtime
            .backfill_task_three_tier_checkpoints(tid, req.dry_run)
            .await
        {
            Ok(report) => (
                axum::http::StatusCode::OK,
                Json(json!({ "ok": true, "dryRun": req.dry_run, "reports": [report] })),
            )
                .into_response(),
            Err(err) => super::api_error(axum::http::StatusCode::BAD_REQUEST, err.message),
        }
    } else {
        let reports = st
            .runtime
            .backfill_all_tasks_three_tier_checkpoints(req.dry_run)
            .await;
        let total_backfilled: usize = reports.iter().map(|r| r.backfilled_count).sum();
        let total_incomplete_before: usize = reports.iter().map(|r| r.incomplete_before).sum();
        let total_incomplete_after: usize = reports.iter().map(|r| r.incomplete_after).sum();
        (
            axum::http::StatusCode::OK,
            Json(json!({
                "ok": true,
                "dryRun": req.dry_run,
                "tasksWithIncomplete": reports.len(),
                "totalIncompleteBefore": total_incomplete_before,
                "totalBackfilled": total_backfilled,
                "totalIncompleteAfter": total_incomplete_after,
                "reports": reports,
            })),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_runtime::KernelRuntime;
    use std::fs;
    use std::sync::Arc;

    #[tokio::test]
    async fn deferred_boot_recovery_serves_health_immediately_and_hydrates_on_completion() {
        let dir = std::env::temp_dir().join(format!(
            "ha-deferred-boot-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));

        let seeded_tid = {
            let seed_rt = KernelRuntime::new(cfg.clone(), true);
            let created = seed_rt
                .create_task(
                    ha_operators::task_ops::TaskCreateInput {
                        title: "persisted-across-ota".into(),
                        directive: "verify deferred recovery".into(),
                        project_id: Some("global".into()),
                        creator_id: Some("global:ceo".into()),
                        agent_key: Some("global:ceo".into()),
                        ..Default::default()
                    },
                    false,
                    ha_runtime::CreateTrustLevel::Internal,
                )
                .unwrap();
            created.snapshot.task_id
        };

        let rt = KernelRuntime::new_deferred_boot_recovery(cfg);
        assert!(!rt.is_boot_recovery_ready());
        let _router = crate::build_router_with_options(
            Arc::clone(&rt),
            None,
            Arc::new(crate::auth::AllowAllPolicy),
        );
        let st = AppState {
            runtime: Arc::clone(&rt),
            ui_root: None,
            auth: Arc::new(crate::auth::AllowAllPolicy),
            ui_cache: Arc::new(crate::routes::ui::UiStaticCache::default()),
        };

        let Json(h_before) = health(State(st.clone())).await;
        assert_eq!(h_before["ok"], true);
        assert_eq!(h_before["bootReady"], false);
        assert_eq!(h_before["booting"], true);

        let Json(snap_before) =
            get_state_snapshot(State(st.clone()), Query(Default::default())).await;
        assert_eq!(snap_before["ok"], true);
        assert_eq!(snap_before["bootReady"], false);
        assert_eq!(snap_before["booting"], true);
        let v_before = snap_before["tasksVersion"].as_u64().unwrap();

        let waiter_rt = Arc::clone(&rt);
        let waiter = tokio::spawn(async move {
            waiter_rt
                .wait_for_boot_recovery(std::time::Duration::from_secs(5))
                .await
        });
        tokio::task::yield_now().await;
        rt.complete_deferred_boot_recovery().await;
        assert!(waiter.await.unwrap());
        assert!(rt.is_boot_recovery_ready());

        let Json(h_after) = health(State(st.clone())).await;
        assert_eq!(h_after["ok"], true);
        assert_eq!(h_after["bootReady"], true);
        assert_eq!(h_after["booting"], false);
        assert!(h_after["tasks"].as_u64().unwrap_or(0) >= 1);

        let Json(snap_after) = get_state_snapshot(State(st), Query(Default::default())).await;
        assert_eq!(snap_after["bootReady"], true);
        assert_eq!(snap_after["booting"], false);
        assert!(snap_after["tasksVersion"].as_u64().unwrap() > v_before);
        assert!(rt.get_task(&seeded_tid).is_some());

        if let Err(err) = fs::remove_dir_all(&dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-server][system] cleanup failed: {err}");
            }
        }
    }

    #[test]
    fn strip_workspace_project_ledgers_clears_nested_tickets_and_bugs() {
        let mut payload = json!({
            "globalProjects": [{ "id": "global", "tickets": ["t1"], "bugs": ["b1"], "agents": [] }],
            "workspaces": [{
                "id": "ws-1",
                "projects": [{ "id": "proj-1", "tickets": ["t2", "t3"], "bugs": ["b2"], "agents": [] }]
            }]
        });
        strip_workspace_project_ledgers(&mut payload);
        assert_eq!(payload["globalProjects"][0]["tickets"], json!([]));
        assert_eq!(payload["globalProjects"][0]["bugs"], json!([]));
        assert_eq!(payload["workspaces"][0]["projects"][0]["tickets"], json!([]));
        assert_eq!(payload["workspaces"][0]["projects"][0]["bugs"], json!([]));
    }
}


