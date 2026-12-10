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

pub async fn get_daemon_permissions(State(st): State<AppState>) -> Json<Value> {
    let data_root = st.runtime.data_root().to_path_buf();
    let res = tokio::task::spawn_blocking(move || crate::daemon::probe_daemon_permissions(&data_root))
        .await
        .unwrap_or_else(|_| json!({ "ok": false }));
    Json(res)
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

#[derive(Deserialize)]
pub struct ActivatePermissionReq {
    pub id: String,
}

pub async fn post_daemon_permission_activate(
    State(st): State<AppState>,
    Json(req): Json<ActivatePermissionReq>,
) -> Response {
    super::json_ok_or_bad_request(crate::daemon::activate_daemon_permission(st.runtime.data_root(), &req.id))
}

pub async fn post_daemon_permissions_complete(State(st): State<AppState>) -> Response {
    super::json_ok_or_bad_request(crate::daemon::complete_daemon_permissions_setup(st.runtime.data_root()))
}

pub async fn post_daemon_restart(State(st): State<AppState>) -> Json<Value> {
    let freeze = st
        .runtime
        .freeze_for_graceful_restart("manual_daemon_restart", 3000)
        .await;
    let mut restart = crate::daemon::trigger_daemon_self_restart();
    if let Some(obj) = restart.as_object_mut() {
        obj.insert("freeze".into(), freeze);
    }
    Json(restart)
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownCachePatternBody {
    pub scope: String,
    pub target_key: String,
    #[serde(default)]
    pub reason: String,
}

pub async fn post_known_cache_pattern(
    State(st): State<AppState>,
    Json(body): Json<KnownCachePatternBody>,
) -> impl IntoResponse {
    match st
        .runtime
        .upsert_known_cache_pattern(&body.scope, &body.target_key, &body.reason)
    {
        Ok(item) => (StatusCode::OK, Json(json!({ "ok": true, "pattern": item }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

pub async fn delete_known_cache_pattern(
    State(st): State<AppState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> impl IntoResponse {
    match st.runtime.remove_known_cache_pattern(&id) {
        Ok(removed) => (StatusCode::OK, Json(json!({ "ok": true, "removed": removed }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct ErrorSamplesQuery {
    pub limit: Option<usize>,
}

pub async fn get_error_samples(
    State(st): State<AppState>,
    Query(q): Query<ErrorSamplesQuery>,
) -> Json<Value> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let items = st.runtime.load_recent_error_samples(limit);
    Json(json!({
        "ok": true,
        "count": items.len(),
        "items": items,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchLogQuery {
    pub root_task_id: Option<String>,
    pub limit: Option<usize>,
}

pub async fn get_dispatch_logs(
    State(st): State<AppState>,
    Query(q): Query<DispatchLogQuery>,
) -> Json<Value> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let items = st.runtime.load_dispatch_events(q.root_task_id.as_deref(), limit);
    Json(json!({
        "ok": true,
        "count": items.len(),
        "items": items,
    }))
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
        json!({
            "ok": true,
            "unchanged": false,
            "tasksVersion": projection.tasks_version,
            "projection": projection,
            "activeTasks": active_tasks,
        })
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "state snapshot failed" }));
    Json(body)
}

pub async fn auth_session() -> Json<Value> {
    Json(json!({ "authenticated": true, "local": true }))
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

/// Single-source backend UI projection schema (`GET /api/system/ui-schema`).
/// Exports status metadata and slice contracts directly from backend FSM definitions
/// so frontend `op-table.js` hydrates from one authoritative source instead of drifting.
pub async fn get_system_ui_schema() -> Json<Value> {
    Json(json!({
        "ok": true,
        "schemaVersion": 1,
        "taskStatuses": {
            "running":          { "label": "运行中", "cardCls": "live", "activeRun": true,  "queued": false, "live": true,  "liveOrReview": true,  "waitingOrBlocked": false, "reopenable": false, "terminal": false },
            "queued":           { "label": "排队中", "cardCls": "live", "activeRun": true,  "queued": true,  "live": true,  "liveOrReview": true,  "waitingOrBlocked": false, "reopenable": false, "terminal": false },
            "created":          { "label": "已创建", "cardCls": "live", "activeRun": true,  "queued": true,  "live": true,  "liveOrReview": true,  "waitingOrBlocked": false, "reopenable": false, "terminal": false },
            "waiting":          { "label": "等待确认", "cardCls": "idle", "activeRun": false, "queued": false, "live": true,  "liveOrReview": true,  "waitingOrBlocked": true,  "reopenable": false, "terminal": false },
            "blocked":          { "label": "已阻塞", "cardCls": "fail", "activeRun": false, "queued": false, "live": true,  "liveOrReview": true,  "waitingOrBlocked": true,  "reopenable": false, "terminal": false },
            "ready_for_review": { "label": "✓ 已交回待验收", "cardCls": "idle", "activeRun": false, "queued": false, "live": false, "liveOrReview": true,  "waitingOrBlocked": false, "reopenable": false, "terminal": false },
            "succeeded":        { "label": "✓ 已完成", "cardCls": "done", "activeRun": false, "queued": false, "live": false, "liveOrReview": false, "waitingOrBlocked": false, "reopenable": false, "terminal": true  },
            "failed":           { "label": "✕ 已失败", "cardCls": "fail", "activeRun": false, "queued": false, "live": false, "liveOrReview": false, "waitingOrBlocked": false, "reopenable": true,  "terminal": true  },
            "stopped":          { "label": "■ 已停止", "cardCls": "idle", "activeRun": false, "queued": false, "live": false, "liveOrReview": false, "waitingOrBlocked": false, "reopenable": true,  "terminal": true  }
        },
        "bugStatuses": {
            "open":        { "pending": true,  "closed": false, "dispatchable": true  },
            "reopened":    { "pending": true,  "closed": false, "dispatchable": true  },
            "in_progress": { "pending": false, "closed": false, "dispatchable": false },
            "resolved":    { "pending": false, "closed": true,  "dispatchable": false },
            "closed":      { "pending": false, "closed": true,  "dispatchable": false }
        },
        "ticketStatuses": {
            "open":        { "done": false, "failed": false, "cardCls": "live" },
            "triaged":     { "done": false, "failed": false, "cardCls": "idle" },
            "in_progress": { "done": false, "failed": false, "cardCls": "live" },
            "blocked":     { "done": false, "failed": true,  "cardCls": "fail" },
            "failed":      { "done": false, "failed": true,  "cardCls": "fail" },
            "rejected":    { "done": true,  "failed": true,  "cardCls": "fail" },
            "resolved":    { "done": true,  "failed": false, "cardCls": "done" },
            "closed":      { "done": true,  "failed": false, "cardCls": "done" },
            "succeeded":   { "done": true,  "failed": false, "cardCls": "done" }
        },
        "designStatuses": {
            "running":          { "running": true,  "waitingHuman": false, "active": true,  "cls": "is-running", "label": "Design 运行中", "btnText": "查看进度 →" },
            "paused_for_human": { "running": false, "waitingHuman": true,  "active": true,  "cls": "is-waiting", "label": "等待人类介入",  "btnText": "介入讨论 →" },
            "ready":            { "running": false, "waitingHuman": true,  "active": true,  "cls": "is-ready",   "label": "已建群 · 待启动", "btnText": "进入 Design →" },
            "approved":         { "running": false, "waitingHuman": false, "active": false, "cls": "is-done",    "label": "已完成 · 已定稿", "btnText": "查看方案 →" },
            "completed":        { "running": false, "waitingHuman": false, "active": false, "cls": "is-done",    "label": "已结束",          "btnText": "查看方案 →" },
            "failed":           { "running": false, "waitingHuman": false, "active": false, "cls": "is-failed",  "label": "已失败停机",      "btnText": "查看详情 →" },
            "stopped":          { "running": false, "waitingHuman": false, "active": false, "cls": "is-done",    "label": "已停止",          "btnText": "查看方案 →" },
            "rejected":         { "running": false, "waitingHuman": false, "active": false, "cls": "is-failed",  "label": "已驳回",          "btnText": "查看详情 →" },
            "cancelled":        { "running": false, "waitingHuman": false, "active": false, "cls": "is-done",    "label": "已取消",          "btnText": "查看方案 →" },
            "closed":           { "running": false, "waitingHuman": false, "active": false, "cls": "is-done",    "label": "已关闭",          "btnText": "查看方案 →" }
        },
        "memoryStatuses": {
            "pending":   { "pending": true,  "approved": false, "rejected": false, "label": "待审批" },
            "approved":  { "pending": false, "approved": true,  "rejected": false, "label": "已通过" },
            "rejected":  { "pending": false, "approved": false, "rejected": true,  "label": "已驳回" },
            "revising":  { "pending": true,  "approved": false, "rejected": false, "label": "修订中" }
        },
        "sliceContracts": {
            "tasks":     { "endpoint": "/api/tasks", "defaultStatusGroup": "active", "defaultLimit": 150, "compactSingle": "/api/tasks/{id}?view=compact" },
            "bugs":      { "endpoint": "/api/bugs", "defaultStatusGroup": "all", "defaultLimit": 40 },
            "dashboard": { "endpoint": "/api/dashboard", "defaultStatusGroup": "active", "defaultLimit": 150 },
            "runtimeStatus": { "endpoint": "/api/runtime/status?includeTasks=false" }
        }
    }))
}

pub async fn get_workspaces(State(st): State<AppState>) -> Json<Value> {
    Json(json!(st.runtime.list_workspaces()))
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

#[derive(Deserialize, Default)]
pub struct ListDirsQuery {
    path: Option<String>,
    #[serde(default, rename = "includeFiles")]
    include_files: bool,
}

pub async fn get_fs_dirs(Query(q): Query<ListDirsQuery>) -> Json<Value> {
    let fallback = std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let requested = q
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&fallback);
    let expanded = if let Some(rest) = requested.strip_prefix("~/") {
        format!("{fallback}/{rest}")
    } else if requested == "~" {
        fallback.clone()
    } else {
        requested.to_string()
    };
    let cur = std::path::PathBuf::from(&expanded);
    let exists = cur.is_dir();
    let parent = cur.parent().map(|p| p.display().to_string());
    let basename = ha_operators::intake_op::default_workspace_name_from_cwd(&expanded);
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if exists {
        if let Ok(rd) = std::fs::read_dir(&cur) {
            for ent in rd.flatten() {
                let p = ent.path();
                let name = ent.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                if p.is_dir() {
                    dirs.push(json!({
                        "name": name,
                        "path": p.display().to_string(),
                    }));
                } else if q.include_files && p.is_file() {
                    let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    files.push(json!({
                        "name": name,
                        "path": p.display().to_string(),
                        "sizeBytes": size_bytes,
                    }));
                }
            }
        }
        dirs.sort_by(|a, b| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
        });
        dirs.truncate(200);
        if q.include_files {
            files.sort_by(|a, b| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase()
                    .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
            });
            files.truncate(200);
        }
    }
    Json(json!({
        "current": cur.display().to_string(),
        "parent": parent,
        "basename": basename,
        "exists": exists,
        "dirs": dirs,
        "files": files,
    }))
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

pub async fn get_project_overview(State(st): State<AppState>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    let explicit_key = ha_types::default_explicit_agent_for_project(&id);
    Json(st.runtime.scope_status(&explicit_key, Some(&id)))
}

#[derive(Deserialize)]
pub struct ModeBody {
    mode: ha_types::SandboxMode,
}

pub async fn set_runtime_mode(State(st): State<AppState>, Json(body): Json<ModeBody>) -> Json<Value> {
    let mode = st.runtime.set_sandbox_mode(body.mode);
    Json(json!({ "ok": true, "sandboxMode": mode }))
}

#[derive(Deserialize)]
pub struct LoggingFlagBody {
    #[serde(rename = "saveSuccessLogs")]
    save_success_logs: bool,
}

pub async fn set_runtime_logging(
    State(st): State<AppState>,
    Json(body): Json<LoggingFlagBody>,
) -> Json<Value> {
    let enabled = st.runtime.set_save_success_logs(body.save_success_logs);
    Json(json!({ "ok": true, "saveSuccessLogs": enabled }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusyInputModeBody {
    mode: ha_types::BusyInputMode,
}

pub async fn set_busy_input_mode(
    State(st): State<AppState>,
    Json(body): Json<BusyInputModeBody>,
) -> Json<Value> {
    let mode = st.runtime.set_busy_input_mode(body.mode);
    Json(json!({ "ok": true, "busyInputMode": mode }))
}

pub async fn get_startup_gate(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "gate": st.runtime.get_startup_inference_gate()
    }))
}

#[derive(Deserialize)]
pub struct StartupGateResolveBody {
    #[serde(rename = "allowInference")]
    allow_inference: bool,
}

pub async fn post_startup_gate_resolve(
    State(st): State<AppState>,
    Json(body): Json<StartupGateResolveBody>,
) -> Json<Value> {
    let gate = st.runtime.resolve_startup_inference_gate(body.allow_inference);
    Json(json!({
        "ok": true,
        "allowInference": body.allow_inference,
        "gate": gate
    }))
}

fn resolve_doc_path_in_workspaces(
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

pub async fn get_file_read(
    State(st): State<AppState>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let raw_path = q.get("path").map(String::as_str).unwrap_or("");
    let hint_cwd = q.get("cwd").map(String::as_str);
    let Some(resolved) = resolve_doc_path_in_workspaces(&st, raw_path, hint_cwd) else {
        return Json(json!({
            "ok": false,
            "error": format!("未找到文档：{raw_path}")
        }));
    };
    match std::fs::read(&resolved) {
        Ok(bytes) => {
            const MAX_PREVIEW_BYTES: usize = 512 * 1024;
            let truncated = bytes.len() > MAX_PREVIEW_BYTES;
            let slice = if truncated {
                &bytes[..MAX_PREVIEW_BYTES]
            } else {
                &bytes[..]
            };
            let content = String::from_utf8_lossy(slice).to_string();
            let name = resolved
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| raw_path.to_string());
            let ext = resolved
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let is_markdown = matches!(ext.as_str(), "md" | "markdown" | "mdx");
            Json(json!({
                "ok": true,
                "path": resolved.display().to_string(),
                "name": name,
                "isMarkdown": is_markdown,
                "truncated": truncated,
                "content": content,
            }))
        }
        Err(err) => Json(json!({
            "ok": false,
            "error": format!("读取文档失败：{err}")
        })),
    }
}

pub async fn post_file_open(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let raw_path = body.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let hint_cwd = body.get("cwd").and_then(|v| v.as_str());
    let Some(resolved) = resolve_doc_path_in_workspaces(&st, raw_path, hint_cwd) else {
        return Json(json!({
            "ok": false,
            "error": format!("未找到文档：{raw_path}")
        }));
    };
    let status = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(&resolved).status()
    } else {
        std::process::Command::new("xdg-open").arg(&resolved).status()
    };
    match status {
        Ok(s) if s.success() => Json(json!({
            "ok": true,
            "path": resolved.display().to_string()
        })),
        Ok(s) => Json(json!({
            "ok": false,
            "error": format!("系统打开返回退出码：{s}")
        })),
        Err(err) => Json(json!({
            "ok": false,
            "error": format!("无法调用系统程序打开：{err}")
        })),
    }
}

#[derive(Deserialize)]
pub struct PathBody {
    path: String,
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

pub async fn post_agent_paths(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<PathBody>,
) -> Response {
    match st.runtime.add_agent_allowed_path(&key, &body.path) {
        Ok(paths) => Json(json!({ "ok": true, "allowedPaths": paths })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

pub async fn post_agent_paths_remove(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<PathBody>,
) -> Response {
    match st.runtime.remove_agent_allowed_path(&key, &body.path) {
        Ok(paths) => Json(json!({ "ok": true, "allowedPaths": paths })).into_response(),
        Err(err) => (StatusCode::BAD_REQUEST, Json(json!({ "error": err.to_string() }))).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConcurrencyBody {
    high_concurrency: Option<bool>,
    max_concurrency: Option<usize>,
}

pub async fn set_project_concurrency(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ConcurrencyBody>,
) -> Json<Value> {
    let updated = st
        .runtime
        .set_project_concurrency(&id, body.high_concurrency, body.max_concurrency);
    Json(json!({
        "projectId": id,
        "concurrency": updated,
        "globalMaxConcurrency": st.runtime.max_concurrent_tasks(),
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

pub async fn post_safety_guard_reset(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "config": st.runtime.reset_safety_guard(),
    }))
}

pub async fn post_safety_guard_test(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let reason = st.runtime.test_safety_guard(
        body.get("command").and_then(|v| v.as_str()),
        body.get("path").and_then(|v| v.as_str()),
    );
    Json(json!({
        "ok": true,
        "blocked": reason.is_some(),
        "reason": reason,
    }))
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

#[derive(Deserialize, Default)]
pub struct InboxListQuery {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    category: Option<String>,
    #[serde(default, rename = "includeDone")]
    include_done: bool,
}

pub async fn get_agent_inbox(
    State(st): State<AppState>,
    Query(q): Query<InboxListQuery>,
) -> Json<Value> {
    let cat = q
        .category
        .as_deref()
        .map(ha_types::InboxCategory::from_str_loose);
    let items: Vec<Value> = st
        .runtime
        .list_inbox_items(q.agent_key.as_deref(), cat, q.include_done)
        .into_iter()
        .map(|it| {
            let ops = ha_operators::fsm::enabled_inbox_operations(it.status);
            let mut val = json!(it);
            if let Some(obj) = val.as_object_mut() {
                obj.insert("availableOperations".into(), json!(ops));
            }
            val
        })
        .collect();
    Json(json!({
        "ok": true,
        "count": items.len(),
        "items": items,
    }))
}

#[derive(Deserialize)]
pub struct InboxClaimBody {
    #[serde(rename = "agentKey")]
    agent_key: Option<String>,
    ids: Vec<String>,
    #[serde(rename = "taskId")]
    task_id: Option<String>,
}

pub async fn post_agent_inbox_claim(
    State(st): State<AppState>,
    Json(body): Json<InboxClaimBody>,
) -> Response {
    match st.runtime.claim_inbox_items(
        body.agent_key.as_deref(),
        &body.ids,
        body.task_id.as_deref(),
    ) {
        Ok(claimed) => Json(json!({ "ok": true, "claimed": claimed })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub struct InboxCompleteBody {
    ids: Vec<String>,
    #[serde(default)]
    dismiss: bool,
}

pub async fn post_agent_inbox_complete(
    State(st): State<AppState>,
    Json(body): Json<InboxCompleteBody>,
) -> Response {
    match st.runtime.complete_inbox_items(&body.ids, body.dismiss) {
        Ok(items) => Json(json!({ "ok": true, "items": items })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn get_pause_state(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "pauseState": st.runtime.get_inference_pause_state(),
    }))
}

#[derive(Deserialize)]
pub struct PauseToggleBody {
    paused: bool,
}

pub async fn post_project_pause(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PauseToggleBody>,
) -> Json<Value> {
    let res = if body.paused {
        st.runtime.pause_project(&id).await
    } else {
        st.runtime.resume_project(&id)
    };
    Json(res)
}

pub async fn post_agent_pause(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<PauseToggleBody>,
) -> Json<Value> {
    let res = if body.paused {
        st.runtime.pause_agent(&key).await
    } else {
        st.runtime.resume_agent(&key)
    };
    Json(res)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaygroundConfigBody {
    playground_dir: String,
}

pub async fn get_playground_config(State(st): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "playgroundDir": st.runtime.playground_dir().display().to_string(),
    }))
}

pub async fn put_playground_config(
    State(st): State<AppState>,
    Json(body): Json<PlaygroundConfigBody>,
) -> Response {
    match st.runtime.set_playground_dir(&body.playground_dir) {
        Ok(dir) => Json(json!({
            "ok": true,
            "playgroundDir": dir.display().to_string(),
        }))
        .into_response(),
        Err(msg) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": msg })),
        )
            .into_response(),
    }
}

