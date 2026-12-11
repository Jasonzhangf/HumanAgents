use crate::AppState;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TicketBody {
    #[serde(default)]
    ticket: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    bug_ids: Vec<String>,
    #[serde(default)]
    assignee_agent_key: Option<String>,
}

pub async fn post_agent_ticket(
    State(st): State<AppState>,
    AxumPath(key): AxumPath<String>,
    Json(body): Json<TicketBody>,
) -> Response {
    let proj_id = ha_types::project_id_from_agent_key(&key);
    let target_proj = if proj_id.is_empty() {
        ha_types::DEFAULT_GLOBAL_PROJECT_ID
    } else {
        proj_id
    };
    let title = body
        .title
        .as_deref()
        .or(body.ticket.as_deref())
        .map(str::trim)
        .unwrap_or("");
    if title.is_empty() {
        return super::json_ok_or_bad_request::<&str>(Err(
            "工单标题（title）不能为空",
        ));
    }
    let description = body
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(title);
    let kind = body
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("simple");
    let policy = match ha_operators::fsm::classify_ticket_dispatch_kind(kind) {
        Ok(p) => p,
        Err(msg) => return super::json_ok_or_bad_request::<String>(Err(msg)),
    };
    let normalized_bug_ids: Vec<String> = body
        .bug_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if policy.require_bug_ids && normalized_bug_ids.is_empty() {
        return super::json_ok_or_bad_request::<String>(Err(format!(
            "派发契约拒绝：工程类 Ticket（kind=`{kind}`）必须关联至少一个 Bug/Feature 单号（bugIds）。"
        )));
    }
    let requested_assignee = body
        .assignee_agent_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    super::json_ok_or_bad_request(
        st.runtime
            .create_structured_ticket_with_bugs(
                target_proj,
                kind,
                title,
                description,
                requested_assignee,
                "user",
                None,
                &normalized_bug_ids,
            )
            .map(|rec| {
                json!({
                    "ok": true,
                    "ticket": st.runtime.project_single_ticket(&rec),
                })
            }),
    )
}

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

pub async fn post_project_review(
    State(st): State<AppState>,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<Value>>,
) -> Response {
    let focus = body.as_ref().and_then(|Json(v)| v.get("focus").and_then(|x| x.as_str()));
    super::json_ok_or_bad_request(
        st.runtime
            .create_project_code_review_task(&id, focus)
            .map(|task| json!({ "ok": true, "task": task })),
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
    super::json_ok_or_bad_request(st.runtime.dispatch_bugs_to_explicit(&bug_ids, actor))
}

pub async fn post_system_reconcile_states(State(st): State<AppState>) -> impl IntoResponse {
    let res = st.runtime.reconcile_global_ticket_and_bug_states();
    (StatusCode::OK, Json(res)).into_response()
}


