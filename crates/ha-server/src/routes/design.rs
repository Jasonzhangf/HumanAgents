use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignDocQuery {
    #[serde(default)]
    pub download: Option<String>,
}

pub(super) fn enrich_design_json(session: &ha_types::DesignSession) -> Value {
    let ops = ha_runtime::KernelRuntime::design_available_operations(session);
    let control = ha_operators::subjects::s8_design_lifecycle::project_design_control(session, &ops);
    let mut val = super::attach_available_ops(json!(session), ops);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("controlProjection".into(), control);
    }
    val
}

pub async fn get_design_document(
    State(state): State<AppState>,
    Path(design_id): Path<String>,
    Query(q): Query<DesignDocQuery>,
) -> Response {
    match state.runtime.read_design_document(&design_id) {
        Ok((filename, _abs_path, content)) => {
            let as_download = matches!(q.download.as_deref(), Some("1" | "true" | "yes"));
            let disp = if as_download {
                format!("attachment; filename=\"{filename}\"")
            } else {
                format!("inline; filename=\"{filename}\"")
            };
            (
                [
                    (header::CONTENT_TYPE, "text/markdown; charset=utf-8".to_string()),
                    (header::CONTENT_DISPOSITION, disp),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                ],
                content,
            )
                .into_response()
        }
        Err(err) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": err.to_string() })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::DesignSessionStatus;
    use std::collections::BTreeMap;

    fn sample_design(status: DesignSessionStatus, with_draft: bool) -> ha_types::DesignSession {
        ha_types::DesignSession {
            design_id: "design-test-1".to_string(),
            project_id: "proj-alpha".to_string(),
            workspace_cwd: Some("/tmp/proj-alpha".to_string()),
            title: "Test design".to_string(),
            goal: "Unify projections".to_string(),
            status,
            participants: Vec::new(),
            round_budget: 6,
            current_round: 1,
            active_ticket_holder_id: None,
            active_task_id: None,
            status_message: None,
            doc_path: None,
            seed_docs: Vec::new(),
            rounds: Vec::new(),
            human_messages: Vec::new(),
            final_design_markdown: with_draft.then(|| "# Draft".to_string()),
            final_design_path: None,
            delivered_ticket_id: None,
            delivered_bug_id: None,
            delivered_bug_kind: None,
            participant_conversations: BTreeMap::new(),
            created_at: "2026-12-13T00:00:00Z".to_string(),
            updated_at: "2026-12-13T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn enrich_design_json_projects_control_and_operations_for_every_status() {
        let cases = [
            (DesignSessionStatus::Ready, false, "ready", true, "interject", Some(6u64)),
            (DesignSessionStatus::Running, false, "running", false, "interject", None),
            (DesignSessionStatus::PausedForHuman, true, "paused", true, "interject", Some(3u64)),
            (DesignSessionStatus::Stopped, true, "paused", true, "interject", Some(3u64)),
            (DesignSessionStatus::Failed, false, "failed", true, "interject", None),
            (DesignSessionStatus::Approved, true, "none", false, "revise", Some(6u64)),
        ];
        for (status, has_draft, exp_bar, exp_edit, exp_submit, exp_rounds) in cases {
            let v = enrich_design_json(&sample_design(status, has_draft));
            let cp = &v["controlProjection"];
            assert_eq!(cp["barMode"], exp_bar, "barMode mismatch for {status:?}");
            assert_eq!(cp["canEditModels"], exp_edit, "canEditModels mismatch for {status:?}");
            assert_eq!(cp["messageSubmitTarget"], exp_submit, "submit target mismatch for {status:?}");
            assert_eq!(cp["defaultContinueRounds"].as_u64(), exp_rounds, "rounds mismatch for {status:?}");
            let ops = v["availableOperations"].as_array().expect("availableOperations array");
            let approve_enabled = ops
                .iter()
                .find(|o| o["op"] == "approve")
                .and_then(|o| o["enabled"].as_bool())
                .unwrap_or(false);
            let exp_approve = has_draft && status != DesignSessionStatus::Approved;
            assert_eq!(approve_enabled, exp_approve, "approve enablement mismatch for {status:?}");
        }
    }
}
