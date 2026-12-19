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
    match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "md" | "markdown" | "mdx" => "text/markdown; charset=utf-8",
        "txt" | "log" | "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "sh" | "toml" | "yaml" | "yml" => "text/plain; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "json" | "jsonl" => "application/json; charset=utf-8",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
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
            Ok::<_, (axum::http::StatusCode, String)>((bytes, infer_file_mime_type(&ext), safe_name))
        })
        .await;
        match outcome {
            Ok(Ok((bytes, mime, safe_name))) => {
                let disp_kind = if as_download { "attachment" } else { "inline" };
                let disp = format!("{disp_kind}; filename=\"{safe_name}\"");
                (
                    axum::http::StatusCode::OK,
                    [
                        (axum::http::header::CONTENT_TYPE, mime.to_string()),
                        (axum::http::header::CONTENT_DISPOSITION, disp),
                    ],
                    bytes,
                )
                    .into_response()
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

fn usize_q(q: &BTreeMap<String, String>, key: &str) -> Option<usize> {
    opt_q(q, key).and_then(|v| v.parse::<usize>().ok())
}

fn u64_q(q: &BTreeMap<String, String>, key: &str) -> Option<u64> {
    opt_q(q, key).and_then(|v| v.parse::<u64>().ok())
}

fn opt_bool_q(q: &BTreeMap<String, String>, key: &str) -> Option<bool> {
    opt_q(q, key).and_then(ha_types::parse_bool_flag)
}

fn q_approval_inbox((st, _q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| st.runtime.approval_inbox_query_handle().list_approval_inbox())
}

fn q_provider_list((st, _q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| st.runtime.get_provider_pool_config())
}

fn q_provider_health((st, _q): ResourceQueryCall) -> QueryFuture {
    sync_json(|| st.runtime.get_provider_health_report())
}

fn q_stats_usage((st, q): ResourceQueryCall) -> QueryFuture {
    let parsed = ha_runtime::stats::UsageStatsQuery {
        range: opt_q(&q, "range").map(ToString::to_string),
        from: opt_q(&q, "from").map(ToString::to_string),
        to: opt_q(&q, "to").map(ToString::to_string),
        provider_id: opt_q(&q, "providerId").map(ToString::to_string),
        model: opt_q(&q, "model").map(ToString::to_string),
        project_id: opt_q(&q, "projectId").map(ToString::to_string),
        agent_category: opt_q(&q, "agentCategory").map(ToString::to_string),
        work_role: opt_q(&q, "workRole").map(ToString::to_string),
        timezone: opt_q(&q, "timezone").map(ToString::to_string),
        save_timezone: opt_bool_q(&q, "saveTimezone"),
    };
    let rt = std::sync::Arc::clone(&st.runtime);
    blocking_json(move || rt.query_usage_stats(&parsed))
}

fn q_runtime_status((st, q): ResourceQueryCall) -> QueryFuture {
    let include_tasks = opt_bool_q(&q, "includeTasks").unwrap_or(true);
    let status_group = opt_q(&q, "statusGroup").map(ToString::to_string);
    let offset = usize_q(&q, "offset").unwrap_or(0);
    let limit = usize_q(&q, "limit");
    let rt = std::sync::Arc::clone(&st.runtime);
    blocking_json(move || {
        let mut v = rt.runtime_status_without_tasks();
        let tasks_version = rt.tasks_version();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("tasksVersion".into(), json!(tasks_version));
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
}

fn q_project_swarm_board((st, q): ResourceQueryCall) -> QueryFuture {
    let project_id = opt_q(&q, "projectId")
        .or_else(|| opt_q(&q, "id"))
        .unwrap_or("")
        .to_string();
    let root_tid = opt_q(&q, "rootTaskId").map(ToString::to_string);
    let since = u64_q(&q, "since");
    let parsed_seqs: Option<Vec<u64>> = opt_q(&q, "seqs").map(|raw| {
        raw.split(',')
            .filter_map(|p| p.trim().parse::<u64>().ok())
            .collect()
    });
    let limit = usize_q(&q, "limit").unwrap_or(100);
    let include_roster = opt_bool_q(&q, "includeRoster").unwrap_or(true);
    let rt = std::sync::Arc::clone(&st.runtime);
    blocking_json(move || {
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
}

fn q_memory_pending((st, q): ResourceQueryCall) -> QueryFuture {
    let pid = opt_q(&q, "projectId").map(ToString::to_string);
    let summary_only = bool_q(&q, "summaryOnly");
    let rt = std::sync::Arc::clone(&st.runtime);
    blocking_json(move || {
        if summary_only {
            rt.list_pending_memories_summary(pid.as_deref())
        } else {
            rt.list_pending_memories_grouped(pid.as_deref())
        }
    })
}

fn q_design_document((st, q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let Some(design_id) = opt_q(&q, "id").or_else(|| opt_q(&q, "designId")) else {
            return super::json_ok_or_bad_request::<&str>(Err("missing required `id` query param"));
        };
        match st.runtime.read_design_document(design_id) {
            Ok((filename, _abs_path, content)) => {
                let disp = if bool_q(&q, "download") {
                    format!("attachment; filename=\"{filename}\"")
                } else {
                    format!("inline; filename=\"{filename}\"")
                };
                (
                    [
                        (axum::http::header::CONTENT_TYPE, "text/markdown; charset=utf-8".to_string()),
                        (axum::http::header::CONTENT_DISPOSITION, disp),
                        (axum::http::header::CACHE_CONTROL, "no-store".to_string()),
                    ],
                    content,
                )
                    .into_response()
            }
            Err(err) => super::api_error(axum::http::StatusCode::NOT_FOUND, err.to_string()),
        }
    })
}

fn q_bug_list((st, q): ResourceQueryCall) -> QueryFuture {
    let pid = opt_q(&q, "projectId").map(ToString::to_string);
    let kind = opt_q(&q, "kind").map(ha_types::BugKind::parse_loose);
    let include_closed = opt_bool_q(&q, "includeClosed").unwrap_or(true);
    let status_group = opt_q(&q, "statusGroup").map(|s| s.to_ascii_lowercase());
    let limit = usize_q(&q, "limit");
    let offset = usize_q(&q, "offset").unwrap_or(0);
    let query = opt_q(&q, "q").unwrap_or_default().to_string();
    let rt = std::sync::Arc::clone(&st.runtime);
    blocking_json(move || {
        let view = rt
            .project_bug_view(
                pid.as_deref(),
                kind,
                include_closed,
                status_group.as_deref(),
                &query,
                limit,
                offset,
            )
            .ok();
        let (bugs, total, has_more) = match view {
            Some(admitted) => {
                let bugs: Vec<Value> = admitted
                    .items
                    .into_iter()
                    .map(|item| super::attach_available_ops(json!(item.bug), item.operations))
                    .collect();
                (bugs, admitted.total_matched, admitted.has_more)
            }
            None => (Vec::new(), 0, false),
        };
        let status = rt.get_auto_dispatch_status_map();
        json!({
            "ok": true,
            "count": bugs.len(),
            "total": total,
            "offset": offset,
            "limit": limit,
            "hasMore": has_more,
            "bugs": bugs,
            "autoDispatchStatus": status,
        })
    })
}

fn q_agent_state((st, q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let Some(key) = opt_q(&q, "agentKey").or_else(|| opt_q(&q, "key")).map(ToString::to_string) else {
            return super::json_ok_or_bad_request::<&str>(Err("missing required `agentKey` query param"));
        };
        let parsed = super::tasks::AgentStateQuery {
            completed_limit: usize_q(&q, "completedLimit"),
            since_version: u64_q(&q, "sinceVersion"),
            tickets_limit: usize_q(&q, "ticketsLimit"),
            tickets_offset: usize_q(&q, "ticketsOffset"),
            include_closed_tickets: opt_bool_q(&q, "includeClosedTickets"),
            include_inbox: opt_bool_q(&q, "includeInbox"),
            include_tickets: opt_bool_q(&q, "includeTickets"),
        };
        super::tasks::query_agent_state_value(st, key, parsed).await.into_response()
    })
}

fn q_agent_debug_context((st, q): ResourceQueryCall) -> QueryFuture {
    Box::pin(async move {
        let Some(key) = opt_q(&q, "agentKey").or_else(|| opt_q(&q, "key")).map(ToString::to_string) else {
            return super::json_ok_or_bad_request::<&str>(Err("missing required `agentKey` query param"));
        };
        let parsed = super::tasks::DebugContextQuery {
            task_id: opt_q(&q, "taskId").map(ToString::to_string),
            req_index: usize_q(&q, "reqIndex"),
        };
        super::tasks::query_agent_debug_context_value(st, key, parsed).await.into_response()
    })
}

fn q_agent_paths((st, q): ResourceQueryCall) -> QueryFuture {
    let Some(key) = opt_q(&q, "agentKey").or_else(|| opt_q(&q, "key")).map(ToString::to_string) else {
        return Box::pin(async move {
            super::json_ok_or_bad_request::<&str>(Err("missing required `agentKey` query param"))
        });
    };
    sync_json(move || {
        let view = st.runtime.resolve_effective_permission_view(
            Some(&key),
            None,
            None,
            None,
            false,
            &[],
            &[],
        );
        json!({
            "ok": true,
            "primaryPath": view.primary_path,
            "allowedPaths": view.registered_allowed_paths,
            "linkedGitWorktrees": view.linked_git_worktrees,
            "effectiveAllowedPaths": view.effective_allowed_paths,
            "sandboxMode": view.sandbox_mode,
            "turboOutsideWorkspaceWriteAllowed": view.turbo_outside_workspace_write_allowed,
        })
    })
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
            .map(super::enrich_design_json)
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

// @table:routes protocol=http_resource_query module=http_api
pub const RESOURCE_QUERY_ROUTES: &[ResourceQueryRouteRow] = &[
    q_row("daemon.permissions", "RuntimeGovernanceState", None, "readonly_query", &[], q_daemon_permissions),
    q_row("cluster.status", "ClusterNodeState", None, "readonly_query", &[], q_cluster_status),
    q_row("qqbot.status", "Gateway", None, "readonly_query", &[], q_qqbot_status),
    q_row("provider.quota", "KernelTomlConfig", None, "readonly_query", &["id", "refresh"], q_provider_quota),
    q_row("provider.list", "KernelTomlConfig", None, "readonly_query", &[], q_provider_list),
    q_row("provider.health", "KernelTomlConfig", None, "readonly_query", &[], q_provider_health),
    q_row("stats.usage", "PowerAndMetricsState", None, "readonly_query", &["range", "from", "to", "providerId", "model", "projectId", "agentCategory", "workRole", "timezone", "saveTimezone"], q_stats_usage),
    q_row("runtime.status", "RuntimeGovernanceState", None, "readonly_query", &["includeTasks", "statusGroup", "limit", "offset"], q_runtime_status),
    q_row("project.swarm_board", "Workspace", None, "readonly_query", &["projectId", "id", "rootTaskId", "since", "seqs", "limit", "includeRoster"], q_project_swarm_board),
    q_row("approval.inbox", "Approval", None, "readonly_query", &[], q_approval_inbox),
    q_row("memory.pending", "MemoryEntry", None, "readonly_query", &["projectId", "summaryOnly"], q_memory_pending),
    q_row("design.document", "DesignSession", None, "readonly_query", &["id", "designId", "download"], q_design_document),
    q_row("bug.list", "Bug", None, "project_scoped", &["projectId", "q", "kind", "includeClosed", "statusGroup", "limit", "offset"], q_bug_list),
    q_row("agent.state", "Task", None, "readonly_query", &["agentKey", "key", "completedLimit", "sinceVersion", "ticketsLimit", "ticketsOffset", "includeClosedTickets", "includeInbox", "includeTickets"], q_agent_state),
    q_row("agent.debug_context", "Turn", None, "readonly_query", &["agentKey", "key", "taskId", "reqIndex"], q_agent_debug_context),
    q_row("agent.paths", "AgentAllowedPathsAndNicknames", None, "readonly_query", &["agentKey", "key"], q_agent_paths),
    q_row("runtime.startup_gate", "PauseAndGateState", None, "readonly_query", &[], q_runtime_startup_gate),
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
}
