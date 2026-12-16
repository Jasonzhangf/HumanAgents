//! Unified Declarative Read-Query Endpoint: `GET /api/query/{resource}/{view}`.
//!
//! Single HTTP query entry point for UI read views (`daemon`, `cluster`, `qqbot`, `provider`,
//! `runtime`, `fs`, `project`, `memory`, `design`, `checkpoint`, `task`, `zterm`, `chat`,
//! `patrol`, `vault`), driven by the static `RESOURCE_QUERY_ROUTES` table (declarative query route table).

use super::api::compact_projected_task;
use crate::AppState;
use ha_runtime::OrchestrationGateway;
use axum::extract::{Path as AxumPath, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use pipeline_runtime::catalog::{checked, Catalog, Operation};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

type QueryFuture = Pin<Box<dyn Future<Output = Response> + Send>>;
pub type ResourceQueryCall = (AppState, BTreeMap<String, String>);
type ResourceQueryHandler = fn(ResourceQueryCall) -> QueryFuture;

pub struct ResourceQueryRouteRow {
    pub route: &'static str,
    pub object: &'static str,
    pub via: Option<(&'static str, &'static str, &'static str)>,
    pub guard: &'static str,
    pub params: &'static [&'static str],
    pub handler: ResourceQueryHandler,
}

const fn q_row(
    route: &'static str,
    object: &'static str,
    via: Option<(&'static str, &'static str, &'static str)>,
    guard: &'static str,
    params: &'static [&'static str],
    handler: ResourceQueryHandler,
) -> ResourceQueryRouteRow {
    ResourceQueryRouteRow {
        route,
        object,
        via,
        guard,
        params,
        handler,
    }
}

fn sync_json(f: impl FnOnce() -> Value) -> QueryFuture {
    let val = f();
    Box::pin(async move { Json(val).into_response() })
}

fn blocking_json<F>(f: F) -> QueryFuture
where
    F: FnOnce() -> Value + Send + 'static,
{
    Box::pin(async move {
        let val = tokio::task::spawn_blocking(f)
            .await
            .unwrap_or_else(|e| json!({ "ok": false, "error": format!("blocking query failed: {e}") }));
        Json(val).into_response()
    })
}

fn opt_q<'a>(q: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    q.get(key).map(String::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn bool_q(q: &BTreeMap<String, String>, key: &str) -> bool {
    matches!(opt_q(q, key), Some("1" | "true" | "yes"))
}

fn q_daemon_permissions((st, _q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let data_root = st.runtime.data_root().to_path_buf();
        let res =
            tokio::task::spawn_blocking(move || crate::daemon::probe_daemon_permissions(&data_root))
                .await
                .unwrap_or_else(|_| json!({ "ok": false }));
        Json(res).into_response()
    })
}

fn q_cluster_status((st, _q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| json!(st.runtime.cluster_status()))
}

fn q_qqbot_status((st, _q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move { Json(st.runtime.qqbot_status().await).into_response() })
}

fn q_provider_quota((st, q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let Some(id) = opt_q(&q, "id").map(ToString::to_string) else {
            return super::json_ok_or_bad_request::<&str>(Err("missing required `id` query param"));
        };
        let force = bool_q(&q, "refresh");
        super::json_ok_or_bad_request(st.runtime.get_provider_quota(&id, force).await)
    })
}

fn q_runtime_startup_gate((st, _q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| {
        json!({
            "ok": true,
            "gate": st.runtime.get_startup_inference_gate(),
        })
    })
}

fn q_fs_dirs((_st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let fallback = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        let requested = opt_q(&q, "path").unwrap_or(&fallback);
        let include_files = bool_q(&q, "includeFiles");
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
                        dirs.push(json!({ "name": name, "path": p.display().to_string() }));
                    } else if include_files && p.is_file() {
                        let size_bytes = ent.metadata().map(|m| m.len()).unwrap_or(0);
                        files.push(json!({
                            "name": name,
                            "path": p.display().to_string(),
                            "sizeBytes": size_bytes,
                        }));
                    }
                }
            }
            let by_name = |a: &Value, b: &Value| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase()
                    .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
            };
            dirs.sort_by(by_name);
            dirs.truncate(200);
            if include_files {
                files.sort_by(by_name);
                files.truncate(200);
            }
        }
        json!({
            "current": cur.display().to_string(),
            "parent": parent,
            "basename": basename,
            "exists": exists,
            "dirs": dirs,
            "files": files,
        })
    })
}

fn q_fs_read((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let raw_path = q.get("path").map(String::as_str).unwrap_or("");
        let hint_cwd = opt_q(&q, "cwd");
        let Some(resolved) = super::system::resolve_doc_path_in_workspaces(&st, raw_path, hint_cwd)
        else {
            return json!({ "ok": false, "error": format!("未找到文档：{raw_path}") });
        };
        match std::fs::read(&resolved) {
            Ok(bytes) => {
                const MAX_PREVIEW_BYTES: usize = 512 * 1024;
                let truncated = bytes.len() > MAX_PREVIEW_BYTES;
                let slice = if truncated { &bytes[..MAX_PREVIEW_BYTES] } else { &bytes[..] };
                let content = String::from_utf8_lossy(slice).to_string();
                let name = resolved
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| raw_path.to_string());
                let ext = resolved
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                json!({
                    "ok": true,
                    "path": resolved.display().to_string(),
                    "name": name,
                    "isMarkdown": matches!(ext.as_str(), "md" | "markdown" | "mdx"),
                    "truncated": truncated,
                    "content": content,
                })
            }
            Err(err) => json!({ "ok": false, "error": format!("读取文档失败：{err}") }),
        }
    })
}

fn q_project_overview((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let id = opt_q(&q, "id").unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
        let explicit_key = ha_types::default_explicit_agent_for_project(id);
        st.runtime.scope_status(&explicit_key, Some(id))
    })
}

fn q_project_center((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let tasks_version = st.runtime.tasks_version();
        if let Some(since) = opt_q(&q, "sinceVersion").and_then(|s| s.parse::<u64>().ok()) {
            if since == tasks_version {
                return json!({
                    "ok": true,
                    "unchanged": true,
                    "tasksVersion": tasks_version,
                });
            }
        }
        let id = opt_q(&q, "id").unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
        let root_task_id = opt_q(&q, "rootTaskId");
        let viewer = opt_q(&q, "viewerAgentKey");
        let section = opt_q(&q, "section");
        let since_version = opt_q(&q, "sinceVersion");
        let parse_usize = |k: &str| opt_q(&q, k).and_then(|s| s.parse::<usize>().ok());
        st.runtime.project_center_projection_with_options(
            id,
            ha_runtime::ProjectCenterOptions {
                root_task_id,
                viewer_agent_key: viewer,
                section,
                since_version,
                history_limit: parse_usize("historyLimit"),
                history_offset: parse_usize("historyOffset").unwrap_or(0),
                done_limit: parse_usize("doneLimit"),
                done_offset: parse_usize("doneOffset").unwrap_or(0),
                deliverables_limit: parse_usize("deliverablesLimit"),
            },
        )
    })
}

#[derive(serde::Deserialize, Default)]
pub struct ProjectCenterQuery {
    #[serde(rename = "rootTaskId")]
    pub root_task_id: Option<String>,
    #[serde(rename = "viewerAgentKey")]
    pub viewer_agent_key: Option<String>,
    pub section: Option<String>,
    #[serde(rename = "sinceVersion")]
    pub since_version: Option<String>,
    #[serde(rename = "historyLimit")]
    pub history_limit: Option<usize>,
    #[serde(rename = "historyOffset")]
    pub history_offset: Option<usize>,
    #[serde(rename = "doneLimit")]
    pub done_limit: Option<usize>,
    #[serde(rename = "doneOffset")]
    pub done_offset: Option<usize>,
    #[serde(rename = "deliverablesLimit")]
    pub deliverables_limit: Option<usize>,
}

/// Unified Project Center Projection API (`GET /api/projects/{project_id}/center`).
pub async fn get_project_center(
    State(st): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Query(q): Query<ProjectCenterQuery>,
) -> Json<Value> {
    let rt = std::sync::Arc::clone(&st.runtime);
    let payload = tokio::task::spawn_blocking(move || {
        rt.project_center_projection_with_options(
            &project_id,
            ha_runtime::ProjectCenterOptions {
                root_task_id: q.root_task_id.as_deref(),
                viewer_agent_key: q.viewer_agent_key.as_deref(),
                section: q.section.as_deref(),
                since_version: q.since_version.as_deref(),
                history_limit: q.history_limit,
                history_offset: q.history_offset.unwrap_or(0),
                done_limit: q.done_limit,
                done_offset: q.done_offset.unwrap_or(0),
                deliverables_limit: q.deliverables_limit,
            },
        )
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "project center projection failed" }));
    Json(payload)
}

#[derive(serde::Deserialize, Default)]
pub struct SwarmBoardQuery {
    #[serde(rename = "rootTaskId")]
    pub root_task_id: Option<String>,
    pub since: Option<u64>,
    pub seqs: Option<String>,
    pub limit: Option<usize>,
    #[serde(rename = "includeRoster")]
    pub include_roster: Option<bool>,
}

/// Shared Swarm Board read API (`GET /api/projects/{project_id}/swarm-board`).
pub async fn get_project_swarm_board(
    State(st): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Query(q): Query<SwarmBoardQuery>,
) -> Json<Value> {
    let rt = std::sync::Arc::clone(&st.runtime);
    let root_tid = q
        .root_task_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let since = q.since;
    let parsed_seqs: Option<Vec<u64>> = q.seqs.as_deref().map(|raw| {
        raw.split(',')
            .filter_map(|p| p.trim().parse::<u64>().ok())
            .collect()
    });
    let limit = q.limit.unwrap_or(100);
    let include_roster = q.include_roster.unwrap_or(true);
    let payload = tokio::task::spawn_blocking(move || {
        let resolved_root = root_tid.or_else(|| rt.resolve_project_swarm_root_task_id(&project_id));
        match resolved_root.as_deref() {
            Some(rid) => rt.read_swarm_board(
                rid,
                since,
                parsed_seqs.as_deref(),
                limit,
                include_roster,
            ),
            None => json!({
                "ok": true,
                "rootTaskId": Value::Null,
                "headSeq": 0,
                "totalMessages": 0,
                "messages": [],
                "screenshots": [],
                "roster": [],
            }),
        }
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "swarm board read failed" }));
    Json(payload)
}

/// Shared Swarm Board post API (`POST /api/projects/{project_id}/swarm-board`).
pub async fn post_project_swarm_board(
    State(st): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let root_tid = body
        .get("rootTaskId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let text = body
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let mentions: Vec<String> = body
        .get("mentions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let res = st
        .runtime
        .post_project_swarm_board_message(&project_id, root_tid, text, &mentions);
    super::json_ok_or_bad_request(res)
}

fn q_memory_stored((st, q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let rt = st.runtime.clone();
        let pid = opt_q(&q, "projectId").map(ToString::to_string);
        let res = tokio::task::spawn_blocking(move || rt.list_stored_memories(pid.as_deref()))
            .await
            .unwrap_or_else(|_| json!({ "ok": false, "total": 0, "items": [] }));
        Json(res).into_response()
    })
}

fn q_memory_reconcile((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || st.runtime.list_memory_reconcile_state(opt_q(&q, "projectId")))
}

fn q_design_list((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let sessions: Vec<Value> = st
            .runtime
            .list_design_sessions(opt_q(&q, "projectId"))
            .iter()
            .map(super::design::enrich_design_json)
            .collect();
        json!({ "ok": true, "designs": sessions })
    })
}

fn q_checkpoint_search((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let sort_asc = opt_q(&q, "sort") == Some("asc");
        let items = st.runtime.search_checkpoints(
            opt_q(&q, "agentKey"),
            opt_q(&q, "q"),
            opt_q(&q, "before"),
            opt_q(&q, "onDate"),
            sort_asc,
        );
        json!({ "count": items.len(), "checkpoints": items })
    })
}

fn q_task_archived((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let tasks: Vec<Value> = st
            .runtime
            .search_archived_tasks(q.get("q").map(String::as_str).unwrap_or(""), opt_q(&q, "agentKey"))
            .into_iter()
            .map(compact_projected_task)
            .collect();
        json!({ "tasks": tasks })
    })
}

fn q_task_detail((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let task_id = opt_q(&q, "taskId").unwrap_or("");
        let detail_id = opt_q(&q, "detailId").unwrap_or("");
        json!({ "detail": st.runtime.get_task_detail(task_id, detail_id) })
    })
}

fn q_zterm_status((st, _q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move { Json(st.runtime.zterm_status().await).into_response() })
}

fn q_zterm_machines((st, _q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move { Json(st.runtime.zterm_list_machines().await).into_response() })
}

fn q_chat_queue((st, q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| {
        let items = st.runtime.list_queued_prompts(opt_q(&q, "agentKey"));
        json!({
            "ok": true,
            "busyInputMode": st.runtime.busy_input_mode(),
            "items": items,
        })
    })
}

fn q_patrol_jobs((st, q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| {
        let now_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let jobs: Vec<Value> = st
            .runtime
            .list_patrol_jobs(opt_q(&q, "projectId"))
            .into_iter()
            .map(|job| {
                let ops = ha_operators::fsm::enabled_patrol_operations(
                    &ha_operators::fsm::PatrolStateView {
                        enabled: job.enabled,
                        silenced_until_epoch: None,
                    },
                    now_epoch,
                );
                super::attach_available_ops(json!(job), ops)
            })
            .collect();
        json!({ "ok": true, "jobs": jobs })
    })
}

fn q_vault_list((st, _q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let store = ha_operators::vault_op::load_machine_vault(st.runtime.data_root());
        let entries = ha_operators::vault_op::list_vault_entries_redacted(&store);
        json!({
            "ok": true,
            "vaultPath": ha_operators::vault_op::vault_file_path(st.runtime.data_root()).display().to_string(),
            "entries": entries,
        })
    })
}

// @table:routes protocol=http_resource_query module=http_api
pub const RESOURCE_QUERY_ROUTES: &[ResourceQueryRouteRow] = &[
    q_row("daemon.permissions", "RuntimeGovernanceState", None, "readonly_query", &[], q_daemon_permissions),
    q_row("cluster.status", "ClusterNodeState", None, "readonly_query", &[], q_cluster_status),
    q_row("qqbot.status", "Gateway", None, "readonly_query", &[], q_qqbot_status),
    q_row("provider.quota", "KernelTomlConfig", None, "readonly_query", &["id", "refresh"], q_provider_quota),
    q_row("runtime.startup_gate", "PauseAndGateState", None, "readonly_query", &[], q_runtime_startup_gate),
    q_row("fs.dirs", "Workspace", None, "readonly_fs_browse", &["path", "includeFiles"], q_fs_dirs),
    q_row("fs.read", "Workspace", None, "workspace_doc_scope", &["path", "cwd"], q_fs_read),
    q_row("project.overview", "Workspace", None, "readonly_query", &["id"], q_project_overview),
    q_row("project.center", "Workspace", None, "readonly_query", &["id", "rootTaskId", "viewerAgentKey"], q_project_center),
    q_row("memory.stored", "MemoryEntry", None, "readonly_query", &["projectId"], q_memory_stored),
    q_row("memory.reconcile", "MemoryReconcileLedger", Some(("MemoryEntry", "owns", "downward")), "readonly_query", &["projectId"], q_memory_reconcile),
    q_row("design.list", "DesignSession", None, "readonly_query", &["projectId"], q_design_list),
    q_row("checkpoint.search", "Task", None, "readonly_query", &["agentKey", "q", "before", "onDate", "sort"], q_checkpoint_search),
    q_row("task.archived", "Task", None, "readonly_query", &["q", "agentKey"], q_task_archived),
    q_row("task.detail", "Task", None, "readonly_query", &["taskId", "detailId"], q_task_detail),
    q_row("zterm.status", "ClusterNodeState", None, "readonly_query", &[], q_zterm_status),
    q_row("zterm.machines", "ClusterNodeState", None, "readonly_query", &[], q_zterm_machines),
    q_row("chat.queue", "QueuedPrompt", None, "readonly_query", &["agentKey"], q_chat_queue),
    q_row("patrol.jobs", "PatrolJob", None, "readonly_query", &["projectId"], q_patrol_jobs),
    q_row("vault.list", "MachineVault", None, "redacted_vault_readonly", &[], q_vault_list),
];

const fn compile_resource_query_catalog_rows(
) -> [Operation<ResourceQueryCall, QueryFuture>; RESOURCE_QUERY_ROUTES.len()] {
    let mut out = [const {
        Operation::new(
            RESOURCE_QUERY_ROUTES[0].route,
            &[],
            RESOURCE_QUERY_ROUTES[0].object,
            RESOURCE_QUERY_ROUTES[0].via,
            RESOURCE_QUERY_ROUTES[0].guard,
            RESOURCE_QUERY_ROUTES[0].handler,
        )
    }; RESOURCE_QUERY_ROUTES.len()];
    let mut i = 0;
    while i < RESOURCE_QUERY_ROUTES.len() {
        let r = &RESOURCE_QUERY_ROUTES[i];
        out[i] = Operation::new(r.route, &[], r.object, r.via, r.guard, r.handler);
        i += 1;
    }
    out
}

const RESOURCE_QUERY_CATALOG_BUF: [Operation<ResourceQueryCall, QueryFuture>;
    RESOURCE_QUERY_ROUTES.len()] = compile_resource_query_catalog_rows();

pub const RESOURCE_QUERY_CATALOG_ROWS: &[Operation<ResourceQueryCall, QueryFuture>] =
    checked(&RESOURCE_QUERY_CATALOG_BUF);

pub fn resource_query_catalog() -> &'static Catalog<'static, ResourceQueryCall, QueryFuture> {
    static CATALOG: OnceLock<Catalog<'static, ResourceQueryCall, QueryFuture>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        Catalog::bind(RESOURCE_QUERY_CATALOG_ROWS, ha_config::ha_ontology())
            .expect("RESOURCE_QUERY_ROUTES must bind cleanly against ha_ontology()")
    })
}

pub fn export_resource_query_routes_json() -> Value {
    Value::Array(
        RESOURCE_QUERY_ROUTES
            .iter()
            .map(|r| {
                json!({
                    "route": r.route,
                    "object": r.object,
                    "guard": r.guard,
                    "params": r.params,
                })
            })
            .collect(),
    )
}

pub async fn get_resource_query(
    State(st): State<AppState>,
    AxumPath((resource, view)): AxumPath<(String, String)>,
    Query(params): Query<BTreeMap<String, String>>,
) -> Response {
    let route_key = format!("{resource}.{view}");
    match resource_query_catalog().resolve(&route_key) {
        Some(bound) => bound.invoke((st, params)).await,
        None => super::json_ok_or_bad_request::<String>(Err(format!(
            "unsupported resource query: {resource}/{view}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn resource_query_routes_are_unique_and_ontology_bound() {
        let catalog = resource_query_catalog();
        let mut seen = BTreeSet::new();
        for row in RESOURCE_QUERY_ROUTES {
            assert!(
                seen.insert(row.route),
                "duplicate route `{}` in RESOURCE_QUERY_ROUTES",
                row.route
            );
            assert!(
                !row.guard.is_empty(),
                "empty guard on query route `{}` in RESOURCE_QUERY_ROUTES",
                row.route
            );
            assert!(
                catalog.resolve(row.route).is_some(),
                "Ontology-bound resource_query_catalog must resolve `{}` -> `{}`",
                row.route,
                row.object
            );
        }
    }
}
