use ha_types::{ReviewReceipt, TaskSnapshot};
use std::path::Path;

/// Minimum byte length of a real standalone Markdown review report file (rejects empty/stub files).
pub const MIN_REVIEW_REPORT_BYTES: usize = 30;

/// Pure validator enforcing the standalone `.md` review report contract (no inline-only prose).
pub fn validate_review_report_file(path: &str) -> Result<String, String> {
    let clean = path.trim();
    if clean.is_empty() {
        return Err(
            "独立 Review 必须提供独立 .md 审查报告路径（reportPath），严禁仅用内联文本代替审查报告。"
                .to_string(),
        );
    }
    if !clean.to_ascii_lowercase().ends_with(".md") {
        return Err(format!(
            "审查报告必须是独立 .md 文件（收到 `{clean}`），严禁内联正文或非 Markdown 路径。"
        ));
    }
    let p = Path::new(clean);
    if !p.is_file() {
        return Err(format!(
            "审查报告文件不存在：`{clean}`。请先调用 review.write_report 落盘独立 .md 审查报告。"
        ));
    }
    let body = std::fs::read_to_string(p).map_err(|e| format!("无法读取审查报告 `{clean}`：{e}"))?;
    if body.trim().len() < MIN_REVIEW_REPORT_BYTES {
        return Err(format!(
            "审查报告内容过短（< {MIN_REVIEW_REPORT_BYTES} 字节）：`{clean}`，请写入包含核查文件、实测证据与结论的完整 .md 报告。"
        ));
    }
    Ok(clean.to_string())
}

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
    report_path: Option<&str>,
) -> ReviewReceipt {
    let verdict = resolve_review_verdict(explicit_verdict, outcome);
    ReviewReceipt {
        receipt_id: format!("rev-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        review_ticket_id: reviewer_snap.ticket_id.clone(),
        reviewer_task_id: reviewer_snap.task_id.clone(),
        reviewer_agent_key: reviewer_holder.to_string(),
        reviewer_provider: reviewer_snap.provider_id.clone(),
        reviewer_model: reviewer_snap.model_override.clone(),
        verdict: verdict.to_string(),
        summary: summary_note.chars().take(400).collect(),
        report_path: report_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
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

    #[test]
    fn validate_review_report_requires_existing_non_empty_markdown_file() {
        assert!(validate_review_report_file("").is_err());
        assert!(validate_review_report_file("/tmp/inline-not-md.txt").is_err());
        assert!(validate_review_report_file("/tmp/definitely-missing-report-99999.md").is_err());
        let tmp = std::env::temp_dir().join(format!(
            "ha-rev-report-test-{}.md",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&tmp, "short").unwrap();
        assert!(validate_review_report_file(&tmp.display().to_string()).is_err());
        std::fs::write(
            &tmp,
            "# Review Report\n\n- Verified files and blackbox tests passed cleanly.\n",
        )
        .unwrap();
        assert!(validate_review_report_file(&tmp.display().to_string()).is_ok());
        let _ = std::fs::remove_file(&tmp);
    }
}
