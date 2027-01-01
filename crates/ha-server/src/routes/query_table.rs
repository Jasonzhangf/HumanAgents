//! Unified Declarative Read-Query Endpoint: `GET /api/query/{resource}/{view}`.
//!
//! Single HTTP query entry point for UI read views (`daemon`, `cluster`, `qqbot`, `provider`,
//! `runtime`, `fs`, `project`, `memory`, `design`, `checkpoint`, `task`, `zterm`, `chat`,
//! `patrol`, `vault`), driven by the static `RESOURCE_QUERY_ROUTES` table (declarative query route table).

use super::api_error;
use super::api::compact_projected_task;
use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use pipeline_runtime::catalog::{checked, Catalog, Operation};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use pipeline_runtime::operators::parse_gate;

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
    parse_gate::first_non_empty(&[q.get(key).map(String::as_str)])
}

fn bool_q(q: &BTreeMap<String, String>, key: &str) -> bool {
    opt_q(q, key).is_some_and(ha_types::is_truthy_flag)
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

fn q_daemon_releases((st, _q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || crate::daemon::list_daemon_releases(st.runtime.data_root()))
}

fn q_daemon_snapshots((st, _q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || crate::daemon::list_state_snapshots_json(st.runtime.data_root()))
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

fn q_runtime_ui_state((st, _q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| {
        json!({
            "ok": true,
            "state": st.runtime.get_ui_state(),
        })
    })
}

fn q_runtime_bedrock_tunables((st, _q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| {
        json!({
            "ok": true,
            "tunables": st.runtime.bedrock_tunables(),
        })
    })
}

fn q_bedrock_health((st, _q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let health = st.runtime.bedrock_health_snapshot();
        json!({
            "ok": true,
            "health": health,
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
        let Some(resolved) = st.runtime.resolve_doc_path_in_workspaces(raw_path, hint_cwd)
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

fn infer_file_mime_type(ext: &str) -> &'static str {
    ha_operators::server_wire_op::lookup_file_mime_type_by_ext(ext)
}

fn q_fs_raw((st, q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let raw_path = q.get("path").cloned().unwrap_or_default();
        let hint_cwd = opt_q(&q, "cwd").map(ToString::to_string);
        let as_download = bool_q(&q, "download");
        let outcome = tokio::task::spawn_blocking(move || {
            let resolved = st
                .runtime
                .resolve_doc_path_in_workspaces(&raw_path, hint_cwd.as_deref())
                .ok_or_else(|| (axum::http::StatusCode::NOT_FOUND, format!("未找到文件：{raw_path}")))?;
            let bytes = std::fs::read(&resolved).map_err(|err| {
                (
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    format!("读取文件失败：{err}"),
                )
            })?;
            let ext = resolved
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let safe_name: String = resolved
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".to_string())
                .chars()
                .map(|c| if c == '"' || c == '\r' || c == '\n' { '_' } else { c })
                .collect();
            let mime = ha_operators::image_gen_op::detect_image_magic(&bytes)
                .map(|(m, _)| m)
                .unwrap_or_else(|| infer_file_mime_type(&ext));
            Ok::<_, (axum::http::StatusCode, String)>((bytes, mime, safe_name))
        })
        .await;
        match outcome {
            Ok(Ok((bytes, mime, safe_name))) => {
                let disp_kind = if as_download { "attachment" } else { "inline" };
                let disp = format!("{disp_kind}; filename=\"{safe_name}\"");
                let mut builder = axum::response::Response::builder()
                    .status(axum::http::StatusCode::OK)
                    .header(axum::http::header::CONTENT_TYPE, mime)
                    .header(axum::http::header::CONTENT_DISPOSITION, disp)
                    .header(axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff");
                if mime.starts_with("image/") {
                    builder = builder.header(
                        axum::http::header::CACHE_CONTROL,
                        "private, max-age=3600",
                    );
                }
                builder
                    .body(axum::body::Body::from(bytes))
                    .unwrap_or_else(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response())
            }
            Ok(Err((code, msg))) => api_error(code, msg),
            Err(e) => (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": format!("blocking read failed: {e}") })),
            )
                .into_response(),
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
pub struct SwarmBoardQuery {
    #[serde(rename = "rootTaskId")]
    pub root_task_id: Option<String>,
    pub since: Option<u64>,
    pub seqs: Option<String>,
    pub limit: Option<usize>,
    #[serde(rename = "includeRoster")]
    pub include_roster: Option<bool>,
    pub kind: Option<String>,
    #[serde(rename = "fromTaskId")]
    pub from_task_id: Option<String>,
    pub scope: Option<String>,
    pub filter: Option<String>,
    #[serde(rename = "agentKey")]
    pub agent_key: Option<String>,
}

use ha_operators::project_center_op::{
    normalize_swarm_board_filter, normalize_swarm_board_scope, SwarmBoardScope,
};

fn viewer_mentions_from_agent_key(agent_key: Option<&str>) -> Option<Vec<String>> {
    agent_key
        .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .map(|v| {
            let mut out = vec![v.clone()];
            if let Some((_, short)) = v.rsplit_once(':') {
                if !short.is_empty() && !out.iter().any(|x| x == short) {
                    out.push(short.to_string());
                }
            }
            out
        })
}

/// Shared Swarm Board read API (`GET /api/projects/{project_id}/swarm-board`).
pub async fn get_project_swarm_board(
    State(st): State<AppState>,
    AxumPath(project_id): AxumPath<String>,
    Query(q): Query<SwarmBoardQuery>,
) -> Json<Value> {
    let rt = std::sync::Arc::clone(&st.runtime);
    let (scope, scope_str) = normalize_swarm_board_scope(q.scope.as_deref());
    let (_, filter_str) = normalize_swarm_board_filter(q.filter.as_deref());
    let effective_project_id = if scope == SwarmBoardScope::Global {
        "global".to_string()
    } else {
        project_id
    };
    let viewer_mentions = viewer_mentions_from_agent_key(q.agent_key.as_deref());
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
    let kind_filter = q
        .kind
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let from_tid_filter = q
        .from_task_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let board_filter = Some(filter_str.to_string());
    let mut payload = tokio::task::spawn_blocking(move || {
        rt.read_scoped_board_filtered(ha_runtime::ScopedBoardQuery {
            project_id: &effective_project_id,
            root_task_id: root_tid.as_deref(),
            since,
            seqs: parsed_seqs.as_deref(),
            limit,
            include_roster,
            kind_filter: kind_filter.as_deref(),
            from_task_id_filter: from_tid_filter.as_deref(),
            board_filter: board_filter.as_deref(),
            viewer_mentions: viewer_mentions.as_deref(),
        })
    })
    .await
    .unwrap_or_else(|_| json!({ "ok": false, "error": "swarm board read failed" }));
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("scope".into(), json!(scope_str));
        obj.insert("filter".into(), json!(filter_str));
    }
    Json(payload)
}

#[cfg(test)]
mod swarm_board_query_tests {
    use super::*;
    use ha_operators::project_center_op::SwarmBoardFilter;

    #[test]
    fn scope_and_filter_normalize_via_tables() {
        assert_eq!(normalize_swarm_board_scope(None), (SwarmBoardScope::Project, "project"));
        assert_eq!(normalize_swarm_board_scope(Some(" GLOBAL ")), (SwarmBoardScope::Global, "global"));
        assert_eq!(normalize_swarm_board_scope(Some("other")), (SwarmBoardScope::Project, "project"));

        assert_eq!(normalize_swarm_board_filter(None), (SwarmBoardFilter::All, "all"));
        assert_eq!(
            normalize_swarm_board_filter(Some("assign_done")),
            (SwarmBoardFilter::AssignDone, "assign_done")
        );
        assert_eq!(
            normalize_swarm_board_filter(Some("mentions_me")),
            (SwarmBoardFilter::MentionsMe, "mentions_me")
        );
        assert_eq!(normalize_swarm_board_filter(Some("unknown")), (SwarmBoardFilter::All, "all"));
    }

    #[test]
    fn viewer_mentions_normalizes_scoped_agent_keys() {
        assert_eq!(
            viewer_mentions_from_agent_key(Some(" proj-a:explicit ")),
            Some(vec!["proj-a:explicit".to_string(), "explicit".to_string()])
        );
        assert_eq!(
            viewer_mentions_from_agent_key(Some("@w1")),
            Some(vec!["w1".to_string()])
        );
        assert_eq!(viewer_mentions_from_agent_key(Some("   ")), None);
        assert!(ha_operators::project_center_op::is_board_assign_or_done_kind("assign"));
        assert!(ha_operators::project_center_op::is_board_assign_or_done_kind("done"));
        assert!(!ha_operators::project_center_op::is_board_assign_or_done_kind("note"));
    }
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

fn q_zterm_targets((st, _q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move { Json(st.runtime.zterm_delivery_targets().await).into_response() })
}

fn q_zterm_deliveries((st, _q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move { Json(st.runtime.zterm_list_deliveries_state().await).into_response() })
}

fn q_zterm_file_hub((st, _q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move { Json(st.runtime.zterm_file_hub_state().await).into_response() })
}

fn q_zterm_sessions((st, q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let Some(device) = opt_q(&q, "device") else {
            return (
                axum::http::StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": "zterm.sessions requires `device`" })),
            )
                .into_response();
        };
        match st.runtime.zterm_list_remote_sessions(&device).await {
            Ok(val) => Json(val).into_response(),
            Err(err) => (
                axum::http::StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            )
                .into_response(),
        }
    })
}

fn q_agent_sessions((st, q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| {
        let include_archived = bool_q(&q, "includeArchived");
        let limit = opt_q(&q, "limit").and_then(|s| s.parse::<usize>().ok());
        st.runtime.list_sessions_json_for_scope(
            opt_q(&q, "agentKey"),
            opt_q(&q, "projectId"),
            include_archived,
            limit,
        )
    })
}

fn q_chat_queue((st, q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| {
        let items = st
            .runtime
            .list_queued_prompts_for_session(opt_q(&q, "agentKey"), opt_q(&q, "sessionId"));
        json!({
            "ok": true,
            "busyInputMode": st.runtime.busy_input_mode(),
            "memoryAuditTriggerMode": st.runtime.memory_audit_trigger_mode(),
            "items": items,
        })
    })
}

fn q_patrol_jobs((st, q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| {
        let jobs = st
            .runtime
            .project_patrol_jobs_for_overview(opt_q(&q, "projectId"));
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

fn q_tech_master_evolution_status((st, _q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        match st.runtime.tech_master_evolution_status_now_json() {
            Ok(v) => v,
            Err(err) => json!({ "ok": false, "error": err }),
        }
    })
}

fn q_tech_master_evolution_history((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let limit = opt_q(&q, "limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(100);
        match st.runtime.tech_master_evolution_history_json(limit) {
            Ok(v) => v,
            Err(err) => json!({ "ok": false, "error": err }),
        }
    })
}

fn q_connection_route_status((st, q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let val = st
            .runtime
            .connection_route_status_json(opt_q(&q, "nodeId"))
            .await;
        Json(val).into_response()
    })
}

fn q_hot_override_status((st, _q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || st.runtime.hot_override_status_json())
}

fn q_plugin_list((st, _q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || match st.runtime.plugin_host.status_json() {
        Ok(mut v) => {
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "rsiAutoEvolveEnabled".to_string(),
                    json!(st.runtime.is_rsi_auto_evolve_enabled()),
                );
                obj.insert(
                    "selfSourceRepoPath".to_string(),
                    json!(st.runtime.self_source_repo_path()),
                );
                obj.insert(
                    "selfSourceProjectId".to_string(),
                    json!(st.runtime.self_source_project_id()),
                );
            }
            v
        }
        Err(err) => json!({ "ok": false, "error": err }),
    })
}

fn q_plugin_cordis_graph((st, _q): ResourceQueryCall) -> QueryFuture {
    sync_json(move || {
        let snapshot = st.runtime.plugin_host.cordis_snapshot();
        match serde_json::to_value(snapshot) {
            Ok(mut v) => {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("ok".to_string(), json!(true));
                }
                v
            }
            Err(err) => json!({ "ok": false, "error": err.to_string() }),
        }
    })
}

fn q_upgrade_inbox_list((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let status_filter = match opt_q(&q, "status") {
            Some(raw) => match ha_types::UpgradeInboxStatus::parse_wire(raw) {
                Some(s) => Some(s),
                None => {
                    return json!({
                        "ok": false,
                        "error": format!("invalid `status` filter: '{raw}'"),
                    });
                }
            },
            None => None,
        };
        let limit = opt_q(&q, "limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 500);
        match st.runtime.upgrade_inbox.list_requests(status_filter, limit) {
            Ok(requests) => json!({ "ok": true, "requests": requests }),
            Err(err) => json!({ "ok": false, "error": err }),
        }
    })
}

fn q_plugin_rehearsal_receipts((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let plugin_id = opt_q(&q, "pluginId").map(ToString::to_string);
        let limit = opt_q(&q, "limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 200);
        match st
            .runtime
            .plugin_host
            .list_rehearsal_receipts(plugin_id.as_deref(), limit)
        {
            Ok(receipts) => json!({ "ok": true, "receipts": receipts }),
            Err(err) => json!({ "ok": false, "error": err }),
        }
    })
}

fn q_hot_override_telemetry((st, q): ResourceQueryCall) -> QueryFuture {
    blocking_json(move || {
        let action = opt_q(&q, "action").unwrap_or("audit_watched").to_string();
        if action == "dry_run_report" {
            let Some(tid) = opt_q(&q, "taskId") else {
                return json!({ "ok": false, "error": "action='dry_run_report' requires `taskId`" });
            };
            return match st.runtime.dry_run_report_json(tid) {
                Ok(v) => v,
                Err(err) => json!({ "ok": false, "error": err }),
            };
        }
        let kind = opt_q(&q, "kind").and_then(ha_operators::fsm::HotOverrideKind::parse);
        let id = opt_q(&q, "id").map(ToString::to_string);
        let since_hours = opt_q(&q, "sinceHours")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(24);
        let only_failures = bool_q(&q, "onlyFailures");
        let limit = opt_q(&q, "limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50);
        match st.runtime.query_override_telemetry_json(
            &action,
            kind,
            id.as_deref(),
            since_hours,
            only_failures,
            limit,
        ) {
            Ok(v) => v,
            Err(err) => json!({ "ok": false, "error": err }),
        }
    })
}

// @table:protocols protocol=http_resource_query module=http_api
pub const RESOURCE_QUERY_ROUTES: &[ResourceQueryRouteRow] = &[
    q_row("daemon.permissions", "RuntimeGovernanceState", None, "readonly_query", &[], q_daemon_permissions),
    q_row("daemon.releases", "DaemonReleaseManifest", None, "readonly_query", &[], q_daemon_releases),
    q_row("daemon.snapshots", "DaemonReleaseManifest", None, "readonly_query", &[], q_daemon_snapshots),
    q_row("cluster.status", "ClusterNodeState", None, "readonly_query", &[], q_cluster_status),
    q_row("qqbot.status", "Gateway", None, "readonly_query", &[], q_qqbot_status),
    q_row("provider.quota", "KernelTomlConfig", None, "readonly_query", &["id", "refresh"], q_provider_quota),
    q_row("runtime.startup_gate", "PauseAndGateState", None, "readonly_query", &[], q_runtime_startup_gate),
    q_row("runtime.ui_state", "RuntimeGovernanceState", None, "readonly_query", &[], q_runtime_ui_state),
    q_row("runtime.bedrock_tunables", "RuntimeGovernanceState", None, "readonly_query", &[], q_runtime_bedrock_tunables),
    q_row("bedrock.health", "RuntimeGovernanceState", None, "readonly_query", &[], q_bedrock_health),
    q_row("fs.dirs", "Workspace", None, "readonly_fs_browse", &["path", "includeFiles"], q_fs_dirs),
    q_row("fs.read", "Workspace", None, "workspace_doc_scope", &["path", "cwd"], q_fs_read),
    q_row("fs.raw", "Workspace", None, "workspace_doc_scope", &["path", "cwd", "download"], q_fs_raw),
    q_row("project.overview", "Workspace", None, "readonly_query", &["id"], q_project_overview),
    q_row(
        "project.center",
        "Workspace",
        None,
        "readonly_query",
        &[
            "id",
            "rootTaskId",
            "viewerAgentKey",
            "section",
            "sinceVersion",
            "historyLimit",
            "historyOffset",
            "doneLimit",
            "doneOffset",
            "deliverablesLimit",
        ],
        q_project_center,
    ),
    q_row("memory.stored", "MemoryEntry", None, "readonly_query", &["projectId"], q_memory_stored),
    q_row("memory.reconcile", "MemoryReconcileLedger", Some(("MemoryEntry", "owns", "downward")), "readonly_query", &["projectId"], q_memory_reconcile),
    q_row("design.list", "DesignSession", None, "readonly_query", &["projectId"], q_design_list),
    q_row("checkpoint.search", "Task", None, "readonly_query", &["agentKey", "q", "before", "onDate", "sort"], q_checkpoint_search),
    q_row("task.archived", "Task", None, "readonly_query", &["q", "agentKey"], q_task_archived),
    q_row("task.detail", "Task", None, "readonly_query", &["taskId", "detailId"], q_task_detail),
    q_row("zterm.status", "ClusterNodeState", None, "readonly_query", &[], q_zterm_status),
    q_row("zterm.machines", "ClusterNodeState", None, "readonly_query", &[], q_zterm_machines),
    q_row("zterm.targets", "ClusterNodeState", None, "readonly_query", &[], q_zterm_targets),
    q_row("zterm.deliveries", "ClusterNodeState", None, "readonly_query", &[], q_zterm_deliveries),
    q_row("zterm.file_hub", "ClusterNodeState", None, "readonly_query", &[], q_zterm_file_hub),
    q_row("zterm.sessions", "ClusterNodeState", None, "readonly_query", &["device"], q_zterm_sessions),
    q_row("agent.sessions", "Task", None, "readonly_query", &["agentKey", "projectId", "includeArchived", "limit"], q_agent_sessions),
    q_row("chat.queue", "QueuedPrompt", None, "readonly_query", &["agentKey", "sessionId"], q_chat_queue),
    q_row("patrol.jobs", "PatrolJob", None, "readonly_query", &["projectId"], q_patrol_jobs),
    q_row("vault.list", "MachineVault", None, "redacted_vault_readonly", &[], q_vault_list),
    q_row("tech_master_evolution.status", "TechMasterEvolution", None, "readonly_query", &[], q_tech_master_evolution_status),
    q_row("tech_master_evolution.history", "TechMasterEvolution", None, "readonly_query", &["limit"], q_tech_master_evolution_history),
    q_row("connection_route.status", "ConnectionRouteState", None, "readonly_query", &["nodeId"], q_connection_route_status),
    q_row("hot_override.status", "HotOverrideAsset", None, "readonly_query", &[], q_hot_override_status),
    q_row("hot_override.telemetry", "HotOverrideAsset", None, "readonly_query", &["action", "kind", "id", "taskId", "sinceHours", "onlyFailures", "limit"], q_hot_override_telemetry),
    q_row("plugin.list", "DynamicPlugin", None, "readonly_query", &[], q_plugin_list),
    q_row("plugin.rehearsal_receipts", "DynamicPlugin", None, "readonly_query", &["pluginId", "limit"], q_plugin_rehearsal_receipts),
    q_row("plugin.cordis_graph", "DynamicPlugin", None, "readonly_query", &[], q_plugin_cordis_graph),
    q_row("upgrade.inbox_list", "UpgradeInbox", None, "readonly_query", &["status", "limit"], q_upgrade_inbox_list),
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
    if let Err(msg) = ha_config::authorize_route_permission("human", "http_query", &route_key) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "ok": false, "error": msg, "route": route_key })),
        )
            .into_response();
    }
    match resource_query_catalog().resolve(&route_key) {
        Some(bound) => bound.invoke((st, params)).await,
        None => super::json_ok_or_bad_request::<String>(Err(format!(
            "unsupported resource query: {resource}/{view}"
        ))),
    }
}


#[cfg(test)]
mod route_permission_tests {
    use super::*;
    use ha_config::ROUTE_PERMISSION_MATRIX_TABLE;

    fn covered(target: &str) -> bool {
        ROUTE_PERMISSION_MATRIX_TABLE.iter().any(|row| {
            row.target == target
                || row.target.strip_suffix(".*").is_some_and(|prefix| {
                    target.starts_with(prefix)
                        && target.as_bytes().get(prefix.len()) == Some(&b'.')
                })
        })
    }

    #[test]
    fn every_resource_query_route_is_covered_by_permission_matrix() {
        for row in RESOURCE_QUERY_ROUTES {
            assert!(
                covered(row.route),
                "resource query route `{}` has no RoutePermissionMatrix coverage",
                row.route
            );
        }
    }

    #[test]
    fn fs_raw_mime_inference_covers_html_markdown_and_rich_binary_deliverables() {
        assert_eq!(infer_file_mime_type("html"), "text/html; charset=utf-8");
        assert_eq!(infer_file_mime_type("md"), "text/markdown; charset=utf-8");
        assert_eq!(infer_file_mime_type("pdf"), "application/pdf");
        assert_eq!(
            infer_file_mime_type("xlsx"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
        assert!(
            RESOURCE_QUERY_ROUTES.iter().any(|r| r.route == "fs.raw"),
            "fs.raw must be registered in RESOURCE_QUERY_ROUTES"
        );
    }

    #[test]
    fn daemon_release_and_snapshot_queries_match_permission_matrix() {
        let catalog = resource_query_catalog();
        for route in ["daemon.releases", "daemon.snapshots"] {
            assert!(catalog.resolve(route).is_some(), "{route} must resolve");
            assert!(ha_config::authorize_route_permission("human", "http_query", route).is_ok());
            assert!(ha_config::authorize_route_permission("cluster_peer", "http_query", route).is_err());
        }
    }

    #[test]
    fn plugin_queries_match_permission_matrix() {
        let catalog = resource_query_catalog();
        for route in [
            "plugin.list",
            "plugin.rehearsal_receipts",
            "runtime.bedrock_tunables",
            "runtime.ui_state",
            "bedrock.health",
        ] {
            assert!(catalog.resolve(route).is_some(), "{route} must resolve");
            assert!(ha_config::authorize_route_permission("human", "http_query", route).is_ok());
            assert!(ha_config::authorize_route_permission("cluster_peer", "http_query", route).is_err());
        }
    }
}
