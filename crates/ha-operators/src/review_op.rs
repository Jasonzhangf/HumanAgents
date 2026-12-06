use ha_types::{ReviewReceipt, TaskSnapshot};

/// Resolves a structured review verdict without brittle prose keyword sniffing.
/// Precedence: explicit typed `verdict` (`"rejected"` / `"fail"` / `"block"` -> `"rejected"`,
/// `"ok"` / `"pass"` / `"approved"` -> `"ok"`) -> `outcome != "succeeded"` -> `"ok"`.
pub fn resolve_review_verdict(explicit_verdict: Option<&str>, outcome: &str) -> &'static str {
    if let Some(raw) = explicit_verdict.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = raw.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "rejected" | "reject" | "failed" | "fail" | "blocked" | "block"
        ) {
            return "rejected";
        }
        if matches!(lower.as_str(), "ok" | "pass" | "passed" | "approved" | "approve") {
            return "ok";
        }
    }
    if outcome != "succeeded" {
        "rejected"
    } else {
        "ok"
    }
}

/// Pure operator that builds an unforgeable runtime `ReviewReceipt` from a completed reviewer task.
pub fn build_review_receipt(
    reviewer_snap: &TaskSnapshot,
    reviewer_holder: &str,
    outcome: &str,
    explicit_verdict: Option<&str>,
    summary_note: &str,
) -> ReviewReceipt {
    let verdict = resolve_review_verdict(explicit_verdict, outcome);
    ReviewReceipt {
        receipt_id: format!("rev-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        reviewer_task_id: reviewer_snap.task_id.clone(),
        reviewer_agent_key: reviewer_holder.to_string(),
        reviewer_provider: reviewer_snap.provider_id.clone(),
        reviewer_model: reviewer_snap.model_override.clone(),
        verdict: verdict.to_string(),
        summary: summary_note.chars().take(400).collect(),
        issued_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_verdict_takes_precedence_over_prose_and_outcome() {
        assert_eq!(resolve_review_verdict(Some("rejected"), "succeeded"), "rejected");
        assert_eq!(resolve_review_verdict(Some("ok"), "failed"), "ok");
        assert_eq!(resolve_review_verdict(None, "failed"), "rejected");
        assert_eq!(resolve_review_verdict(None, "succeeded"), "ok");
    }
}
