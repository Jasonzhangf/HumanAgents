use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct BugsQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
    q: Option<String>,
    kind: Option<String>,
    #[serde(rename = "includeClosed")]
    include_closed: Option<bool>,
    #[serde(rename = "statusGroup")]
    status_group: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

fn enrich_bug_json(bug: &ha_types::BugRecord) -> Value {
    super::attach_available_ops(json!(bug), ha_operators::fsm::enabled_bug_operations(bug))
}

pub async fn get_bugs(
    State(st): State<AppState>,
    Query(q): Query<BugsQuery>,
) -> Json<Value> {
    let rt = std::sync::Arc::clone(&st.runtime);
    let pid = q
        .project_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let kind = q
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ha_types::BugKind::parse_loose);
    let include_closed = q.include_closed.unwrap_or(true);
    let status_group = q
        .status_group
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let limit = q.limit;
    let offset = q.offset.unwrap_or(0);
    let query = q.q.unwrap_or_default();
    let (bugs, total, has_more, auto_dispatch_status) = tokio::task::spawn_blocking(move || {
        let mut matched: Vec<_> = rt
            .search_bugs(pid.as_deref(), &query, kind, include_closed)
            .into_iter()
            .filter(|b| match status_group.as_deref() {
                Some("active") | Some("open") => !b.status.is_closed_like(),
                Some("closed") => b.status.is_closed_like(),
                _ => true,
            })
            .collect();
        let total = matched.len();
        let iter = matched.drain(..).skip(offset);
        let bugs: Vec<Value> = match limit {
            Some(lim) => iter.take(lim).map(|b| enrich_bug_json(&b)).collect(),
            None => iter.map(|b| enrich_bug_json(&b)).collect(),
        };
        let has_more = offset.saturating_add(bugs.len()) < total;
        let status = rt.get_auto_dispatch_status_map();
        (bugs, total, has_more, status)
    })
    .await
    .unwrap_or_else(|_| (Vec::new(), 0, false, json!({})));
    Json(json!({
        "ok": true,
        "count": bugs.len(),
        "total": total,
        "offset": offset,
        "limit": limit,
        "hasMore": has_more,
        "bugs": bugs,
        "autoDispatchStatus": auto_dispatch_status,
    }))
}

pub async fn post_bug(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let pid = body.get("projectId").and_then(|v| v.as_str());
    let kind = body
        .get("kind")
        .and_then(|v| v.as_str())
        .map(ha_types::BugKind::parse_loose)
        .unwrap_or(ha_types::BugKind::Bug);
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let description = body.get("description").and_then(|v| v.as_str()).unwrap_or("");
    let severity = body.get("severity").and_then(|v| v.as_str());
    let source = body.get("source").and_then(|v| v.as_str()).or(Some("user"));
    let tags: Vec<String> = body
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
        .unwrap_or_default();
    let evidence: Vec<String> = body
        .get("evidence")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect())
        .unwrap_or_default();
    super::json_ok_or_bad_request(
        st.runtime
            .create_bug(pid, kind, title, description, severity, source, tags, evidence, "user")
            .map(|bug| json!({ "ok": true, "bug": enrich_bug_json(&bug) })),
    )
}

pub async fn post_bug_reopen(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let reason = body.get("reason").and_then(|v| v.as_str()).unwrap_or("问题复现，重新打开");
    let evidence = body.get("evidence").and_then(|v| v.as_str());
    let source = body.get("source").and_then(|v| v.as_str()).or(Some("user"));
    super::json_ok_or_bad_request(
        st.runtime
            .reopen_bug(&id, reason, evidence, source, "user")
            .map(|bug| json!({ "ok": true, "bug": enrich_bug_json(&bug) })),
    )
}

pub async fn post_bug_update(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let status = body.get("status").and_then(|v| v.as_str()).and_then(ha_types::BugStatus::parse_loose);
    let note = body.get("note").and_then(|v| v.as_str());
    let evidence = body.get("evidence").and_then(|v| v.as_str());
    let resolution = body.get("resolution").and_then(|v| v.as_str());
    let linked = body.get("linkedTicketId").and_then(|v| v.as_str());
    super::json_ok_or_bad_request(
        st.runtime
            .update_bug(&id, status, note, evidence, resolution, linked, "user")
            .map(|bug| json!({ "ok": true, "bug": enrich_bug_json(&bug) })),
    )
}

