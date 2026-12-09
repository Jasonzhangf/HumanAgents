use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct TicketBody {
    ticket: String,
}

pub async fn post_agent_ticket(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<TicketBody>,
) -> Json<Value> {
    let proj_id = ha_types::project_id_from_agent_key(&key);
    let target_proj = if proj_id.is_empty() {
        ha_types::DEFAULT_GLOBAL_PROJECT_ID
    } else {
        proj_id
    };
    match st.runtime.create_structured_ticket(
        target_proj,
        "feature",
        body.ticket.trim(),
        body.ticket.trim(),
        None,
        &key,
        None,
    ) {
        Ok(rec) => Json(json!({ "ok": true, "ticket": rec })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

#[derive(Deserialize)]
pub struct BugsQuery {
    #[serde(rename = "projectId")]
    project_id: Option<String>,
    q: Option<String>,
    kind: Option<String>,
    #[serde(rename = "includeClosed")]
    include_closed: Option<bool>,
}

fn enrich_bug_json(bug: &ha_types::BugRecord) -> Value {
    let mut val = json!(bug);
    if let Some(obj) = val.as_object_mut() {
        let ops = ha_operators::fsm::enabled_bug_operations(bug);
        obj.insert("availableOperations".into(), json!(ops));
    }
    val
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
    let query = q.q.unwrap_or_default();
    let (bugs, auto_dispatch_status) = tokio::task::spawn_blocking(move || {
        let bugs: Vec<Value> = rt
            .search_bugs(pid.as_deref(), &query, kind, include_closed)
            .iter()
            .map(enrich_bug_json)
            .collect();
        let status = rt.get_auto_dispatch_status_map();
        (bugs, status)
    })
    .await
    .unwrap_or_else(|_| (Vec::new(), json!({})));
    Json(json!({
        "ok": true,
        "count": bugs.len(),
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
    match st
        .runtime
        .create_bug(pid, kind, title, description, severity, source, tags, evidence, "user")
    {
        Ok(bug) => (StatusCode::OK, Json(json!({ "ok": true, "bug": enrich_bug_json(&bug) }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_bug_reopen(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let reason = body
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("问题复现，重新打开");
    let evidence = body.get("evidence").and_then(|v| v.as_str());
    let source = body.get("source").and_then(|v| v.as_str()).or(Some("user"));
    match st.runtime.reopen_bug(&id, reason, evidence, source, "user") {
        Ok(bug) => (StatusCode::OK, Json(json!({ "ok": true, "bug": enrich_bug_json(&bug) }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_bug_review(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> Response {
    let focus = body
        .as_ref()
        .and_then(|Json(v)| v.get("focus").and_then(|x| x.as_str()));
    match st.runtime.create_bug_review_task(&id, focus) {
        Ok(task) => (StatusCode::OK, Json(json!({ "ok": true, "task": task }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_project_review(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> Response {
    let focus = body
        .as_ref()
        .and_then(|Json(v)| v.get("focus").and_then(|x| x.as_str()));
    match st.runtime.create_project_code_review_task(&id, focus) {
        Ok(task) => (StatusCode::OK, Json(json!({ "ok": true, "task": task }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_bug_update(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    let status = body
        .get("status")
        .and_then(|v| v.as_str())
        .and_then(ha_types::BugStatus::parse_loose);
    let note = body.get("note").and_then(|v| v.as_str());
    let evidence = body.get("evidence").and_then(|v| v.as_str());
    let resolution = body.get("resolution").and_then(|v| v.as_str());
    let linked = body.get("linkedTicketId").and_then(|v| v.as_str());
    match st
        .runtime
        .update_bug(&id, status, note, evidence, resolution, linked, "user")
    {
        Ok(bug) => (StatusCode::OK, Json(json!({ "ok": true, "bug": enrich_bug_json(&bug) }))).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_bugs_dispatch(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> Response {
    let mut bug_ids: Vec<String> = body
        .get("bugIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if bug_ids.is_empty() {
        if let Some(single) = body.get("bugId").and_then(|v| v.as_str()).map(str::trim) {
            if !single.is_empty() {
                bug_ids.push(single.to_string());
            }
        }
    }
    let actor = body
        .get("actor")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("user");
    match st.runtime.dispatch_bugs_to_explicit(&bug_ids, actor) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn post_system_reconcile_states(State(st): State<AppState>) -> impl IntoResponse {
    let res = st.runtime.reconcile_global_ticket_and_bug_states();
    (StatusCode::OK, Json(res)).into_response()
}


