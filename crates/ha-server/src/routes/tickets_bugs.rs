use crate::AppState;
use axum::extract::{Query, State};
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
        let view = rt
            .project_bug_view(ha_runtime::bugs::BugViewQuery {
                project_id: pid.as_deref(),
                kind_filter: kind,
                include_closed,
                status_group: status_group.as_deref(),
                query: &query,
                limit,
                offset,
            })
            .ok();
        let (bugs, total, has_more) = match view {
            Some(admitted) => {
                let total_matched = admitted.total_matched();
                let has_more = admitted.has_more();
                let bugs: Vec<Value> = admitted
                    .into_parts()
                    .items
                    .into_iter()
                    .map(|item| super::attach_available_ops(json!(item.bug), item.operations))
                    .collect();
                (bugs, total_matched, has_more)
            }
            None => (Vec::new(), 0, false),
        };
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
