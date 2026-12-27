// @evolution:slow-bedrock
//! Sole owner for the persisted human-gated Upgrade Inbox (`~/.humanagent/upgrade_inbox.json`).
//! Uses Atomic Write-Rename (`ha_store::TypedStateTable::write`) for every state mutation.
//! Zero custom SHA-256 hashes; deduplication uses normalized `<target_plugin>::<signature>`.

use ha_operators::fsm::{
    compute_upgrade_dedup_key, evaluate_upgrade_inbox_transition, normalize_upgrade_category,
    upgrade_inbox_fsm_op::classify_upgrade_target_category_with_overrides, UpgradeInboxOp,
};
use ha_types::{UpgradeInboxState, UpgradeInboxStatus, UpgradeRequestRecord};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const UPGRADE_INBOX_FILE: &str = "upgrade_inbox.json";

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

fn clean_non_empty(raw: &str, field: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("upgrade request requires non-empty `{field}`"));
    }
    Ok(trimmed.to_string())
}

fn clean_evidence_refs(evidence_refs: &[String]) -> Result<Vec<String>, String> {
    let mut cleaned = Vec::new();
    for raw in evidence_refs {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !cleaned.iter().any(|e: &String| e == trimmed) {
            cleaned.push(trimmed.to_string());
        }
    }
    if cleaned.is_empty() {
        return Err(
            "upgrade request requires at least one non-empty `evidenceRefs` entry".to_string(),
        );
    }
    Ok(cleaned)
}

fn resolve_category(
    target_plugin: &str,
    category_hint: Option<&str>,
    category_overrides: &BTreeMap<String, String>,
) -> Result<String, String> {
    if let Some(raw) = category_hint.map(str::trim).filter(|s| !s.is_empty()) {
        let norm = normalize_upgrade_category(raw).ok_or_else(|| {
            format!(
                "invalid upgrade category `{raw}`; expected low_risk_plugin, high_risk_plugin, or kernel_ota"
            )
        })?;
        return Ok(norm.to_string());
    }
    Ok(classify_upgrade_target_category_with_overrides(target_plugin, category_overrides).to_string())
}

/// Borrowed parameters for `UpgradeInboxStore::submit_request_with_overrides`.
pub struct SubmitUpgradeRequest<'a> {
    pub reporter: &'a str,
    pub target_plugin: &'a str,
    pub summary: &'a str,
    pub desired_capability: &'a str,
    pub evidence_refs: &'a [String],
    pub category_hint: Option<&'a str>,
    pub category_overrides: &'a BTreeMap<String, String>,
}

/// Durable single-owner store for `~/.humanagent/upgrade_inbox.json`.
pub struct UpgradeInboxStore {
    table: ha_store::TypedStateTable<UpgradeInboxState>,
    write_lock: Mutex<()>,
}

impl UpgradeInboxStore {
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        let path = data_root.into().join(UPGRADE_INBOX_FILE);
        Self {
            table: ha_store::TypedStateTable::new(path),
            write_lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        self.table.path()
    }

    fn load_state(&self) -> Result<UpgradeInboxState, String> {
        self.table
            .read_or_default()
            .map_err(|e| format!("failed to read {}: {e}", self.table.path().display()))
    }

    fn save_state(&self, state: &UpgradeInboxState) -> Result<(), String> {
        self.table
            .write(state)
            .map_err(|e| format!("failed to persist {}: {e}", self.table.path().display()))
    }

    /// Submit a structured upgrade request using default target category classification.
    pub fn submit_request(
        &self,
        reporter: &str,
        target_plugin: &str,
        summary: &str,
        desired_capability: &str,
        evidence_refs: &[String],
        category_hint: Option<&str>,
    ) -> Result<(UpgradeRequestRecord, bool), String> {
        let empty = BTreeMap::new();
        self.submit_request_with_overrides(SubmitUpgradeRequest {
            reporter,
            target_plugin,
            summary,
            desired_capability,
            evidence_refs,
            category_hint,
            category_overrides: &empty,
        })
    }

    /// Submit a structured upgrade request applying hot-reloadable `category_overrides`
    /// (overrides may never downgrade `kernel_ota` targets). Deduplicates on normalized `dedupKey`
    /// against active (non-terminal) requests, merges `reporters` & `evidenceRefs`, and increments
    /// `reportCount`. Never starts execution or sets `autoPromoteLowRisk = true`.
    pub fn submit_request_with_overrides(
        &self,
        req: SubmitUpgradeRequest<'_>,
    ) -> Result<(UpgradeRequestRecord, bool), String> {
        let target = clean_non_empty(req.target_plugin, "targetPlugin")?;
        let summary_clean = clean_non_empty(req.summary, "summary")?;
        let capability = clean_non_empty(req.desired_capability, "desiredCapability")?;
        let evidence = clean_evidence_refs(req.evidence_refs)?;
        let reporter_clean = req.reporter.trim();
        let reporter_key = if reporter_clean.is_empty() {
            "unknown".to_string()
        } else {
            reporter_clean.to_string()
        };
        let dedup_key = compute_upgrade_dedup_key(&target, &summary_clean);
        let category = resolve_category(&target, req.category_hint, req.category_overrides)?;

        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let ts = now_ms();

        if let Some(existing) = state
            .requests
            .iter_mut()
            .find(|r| r.dedup_key == dedup_key && !r.status.is_terminal())
        {
            if !existing.reporters.iter().any(|r| r == &reporter_key) {
                existing.reporters.push(reporter_key);
            }
            for ev in evidence {
                if !existing.evidence_refs.iter().any(|e| e == &ev) {
                    existing.evidence_refs.push(ev);
                }
            }
            existing.report_count = existing.report_count.saturating_add(1);
            existing.updated_at_ms = ts;
            let cloned = existing.clone();
            state.updated_at_ms = ts;
            self.save_state(&state)?;
            return Ok((cloned, false));
        }

        let request_id = format!("upg-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let record = UpgradeRequestRecord {
            request_id,
            dedup_key,
            target_plugin: target,
            category,
            summary: summary_clean,
            desired_capability: capability,
            evidence_refs: evidence,
            reporters: vec![reporter_key],
            report_count: 1,
            triage_summary: None,
            status: UpgradeInboxStatus::PendingApproval,
            auto_promote_low_risk: false,
            worktree_hint: None,
            rehearsal_receipt_id: None,
            reject_reason: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            approved_at_ms: None,
            decided_by: None,
        };
        state.requests.push(record.clone());
        state.updated_at_ms = ts;
        self.save_state(&state)?;
        Ok((record, true))
    }

    pub fn list_requests(
        &self,
        status_filter: Option<UpgradeInboxStatus>,
        limit: usize,
    ) -> Result<Vec<UpgradeRequestRecord>, String> {
        let state = self.load_state()?;
        let cap = limit.clamp(1, 500);
        let mut items: Vec<UpgradeRequestRecord> = state
            .requests
            .into_iter()
            .filter(|r| status_filter.is_none_or(|s| r.status == s))
            .collect();
        items.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| a.request_id.cmp(&b.request_id))
        });
        items.truncate(cap);
        Ok(items)
    }

    pub fn get_request(&self, request_id: &str) -> Result<Option<UpgradeRequestRecord>, String> {
        let id = request_id.trim();
        let state = self.load_state()?;
        Ok(state.requests.into_iter().find(|r| r.request_id == id))
    }

    /// Read-only triage annotation allowed ONLY while `status == PendingApproval`.
    pub fn attach_triage(
        &self,
        request_id: &str,
        triage_summary: &str,
        category: Option<&str>,
    ) -> Result<UpgradeRequestRecord, String> {
        let id = clean_non_empty(request_id, "requestId")?;
        let triage = clean_non_empty(triage_summary, "triageSummary")?;
        let refined_category = match category.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(
                normalize_upgrade_category(raw)
                    .ok_or_else(|| {
                        format!(
                            "invalid upgrade category `{raw}`; expected low_risk_plugin, high_risk_plugin, or kernel_ota"
                        )
                    })?
                    .to_string(),
            ),
            None => None,
        };

        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let ts = now_ms();
        let rec = state
            .requests
            .iter_mut()
            .find(|r| r.request_id == id)
            .ok_or_else(|| format!("upgrade request not found: `{id}`"))?;
        let next = evaluate_upgrade_inbox_transition(rec.status, UpgradeInboxOp::AttachTriage)?;
        rec.status = next;
        rec.triage_summary = Some(triage);
        if let Some(cat) = refined_category {
            rec.category = cat;
        }
        rec.updated_at_ms = ts;
        let cloned = rec.clone();
        state.updated_at_ms = ts;
        self.save_state(&state)?;
        Ok(cloned)
    }

    /// Human Gate 1 approval (`PendingApproval -> Approved`).
    pub fn approve_request(
        &self,
        request_id: &str,
        auto_promote_low_risk: bool,
        decided_by: &str,
    ) -> Result<UpgradeRequestRecord, String> {
        let id = clean_non_empty(request_id, "requestId")?;
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let ts = now_ms();
        let rec = state
            .requests
            .iter_mut()
            .find(|r| r.request_id == id)
            .ok_or_else(|| format!("upgrade request not found: `{id}`"))?;
        let next = evaluate_upgrade_inbox_transition(rec.status, UpgradeInboxOp::Approve)?;
        rec.status = next;
        rec.auto_promote_low_risk = auto_promote_low_risk;
        rec.worktree_hint = Some(format!("upgrade-{id}"));
        rec.approved_at_ms = Some(ts);
        rec.decided_by = Some(decided_by.trim().to_string());
        rec.updated_at_ms = ts;
        let cloned = rec.clone();
        state.updated_at_ms = ts;
        self.save_state(&state)?;
        Ok(cloned)
    }

    /// Human Gate 1 rejection (`PendingApproval -> Rejected`).
    pub fn reject_request(
        &self,
        request_id: &str,
        reason: Option<&str>,
        decided_by: &str,
    ) -> Result<UpgradeRequestRecord, String> {
        let id = clean_non_empty(request_id, "requestId")?;
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let ts = now_ms();
        let rec = state
            .requests
            .iter_mut()
            .find(|r| r.request_id == id)
            .ok_or_else(|| format!("upgrade request not found: `{id}`"))?;
        let next = evaluate_upgrade_inbox_transition(rec.status, UpgradeInboxOp::Reject)?;
        rec.status = next;
        rec.reject_reason = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        rec.decided_by = Some(decided_by.trim().to_string());
        rec.updated_at_ms = ts;
        let cloned = rec.clone();
        state.updated_at_ms = ts;
        self.save_state(&state)?;
        Ok(cloned)
    }

    pub fn mark_in_progress(&self, request_id: &str) -> Result<UpgradeRequestRecord, String> {
        self.transition_simple(request_id, UpgradeInboxOp::StartWork, None)
    }

    pub fn mark_rehearsal_passed(
        &self,
        request_id: &str,
        receipt_id: &str,
    ) -> Result<UpgradeRequestRecord, String> {
        let receipt = clean_non_empty(receipt_id, "rehearsalReceiptId")?;
        self.transition_simple(
            request_id,
            UpgradeInboxOp::MarkRehearsalPassed,
            Some(receipt),
        )
    }

    pub fn mark_completed(&self, request_id: &str) -> Result<UpgradeRequestRecord, String> {
        self.transition_simple(request_id, UpgradeInboxOp::Complete, None)
    }

    fn transition_simple(
        &self,
        request_id: &str,
        op: UpgradeInboxOp,
        receipt_id: Option<String>,
    ) -> Result<UpgradeRequestRecord, String> {
        let id = clean_non_empty(request_id, "requestId")?;
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = self.load_state()?;
        let ts = now_ms();
        let rec = state
            .requests
            .iter_mut()
            .find(|r| r.request_id == id)
            .ok_or_else(|| format!("upgrade request not found: `{id}`"))?;
        let next = evaluate_upgrade_inbox_transition(rec.status, op)?;
        rec.status = next;
        if let Some(rid) = receipt_id {
            rec.rehearsal_receipt_id = Some(rid);
        }
        rec.updated_at_ms = ts;
        let cloned = rec.clone();
        state.updated_at_ms = ts;
        self.save_state(&state)?;
        Ok(cloned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(PathBuf);
    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let base = if Path::new("/Volumes/extension/tmp").exists() {
                PathBuf::from("/Volumes/extension/tmp/humanagent")
            } else {
                std::env::temp_dir().join("humanagent")
            };
            let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4().simple()));
            ha_store::ensure_dir_exists(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            if let Err(err) = ha_store::remove_dir_all_if_exists(&self.0) {
                eprintln!("[upgrade-inbox-test] cleanup failed for {}: {err}", self.0.display());
            }
        }
    }

    #[test]
    fn submit_request_with_overrides_reclassifies_non_kernel_targets() {
        let guard = TempDirGuard::new("ha-upg-overrides");
        let store = UpgradeInboxStore::new(&guard.0);
        let overrides = BTreeMap::from([
            ("ha-plugin-qqbot".to_string(), "low_risk_plugin".to_string()),
            ("kernel-ota".to_string(), "low_risk_plugin".to_string()),
        ]);

        let ev1 = ["task-201".to_string()];
        let (overridden, _) = store
            .submit_request_with_overrides(SubmitUpgradeRequest {
                reporter: "p1:explicit",
                target_plugin: "ha-plugin-qqbot",
                summary: "Tune reconnect jitter",
                desired_capability: "Configurable jitter",
                evidence_refs: &ev1,
                category_hint: None,
                category_overrides: &overrides,
            })
            .unwrap();
        assert_eq!(overridden.category, "low_risk_plugin");

        // Safety invariant: overrides may never downgrade kernel_ota.
        let ev2 = ["task-202".to_string()];
        let (kernel, _) = store
            .submit_request_with_overrides(SubmitUpgradeRequest {
                reporter: "p1:explicit",
                target_plugin: "kernel-ota",
                summary: "Modify WAL format",
                desired_capability: "Keep kernel_ota locked",
                evidence_refs: &ev2,
                category_hint: None,
                category_overrides: &overrides,
            })
            .unwrap();
        assert_eq!(kernel.category, "kernel_ota");
    }

    #[test]
    fn submit_deduplicates_merges_reporters_and_rejects_missing_evidence() {
        let guard = TempDirGuard::new("ha-upg-dedup");
        let store = UpgradeInboxStore::new(&guard.0);

        assert!(store
            .submit_request("p1:explicit", "ha-plugin-qqbot", "Crash", "Recover", &[], None)
            .is_err());
        assert!(store
            .submit_request(
                "p1:explicit",
                "ha-plugin-qqbot",
                "Crash",
                "Recover",
                &["   ".into()],
                None
            )
            .is_err());

        let (first, created_first) = store
            .submit_request(
                "p1:explicit",
                "ha-plugin-qqbot",
                "Reconnect loop on timeout!",
                "Bounded exponential backoff",
                &["task-101".into()],
                None,
            )
            .unwrap();
        assert!(created_first);
        assert_eq!(first.status, UpgradeInboxStatus::PendingApproval);
        assert_eq!(first.report_count, 1);
        assert_eq!(first.category, "high_risk_plugin");
        assert!(!first.auto_promote_low_risk);

        let (merged, created_second) = store
            .submit_request(
                "global:ceo",
                "HA-PLUGIN-QQBOT",
                "reconnect loop on timeout",
                "Bounded exponential backoff",
                &["task-101".into(), "log:line-42".into()],
                None,
            )
            .unwrap();
        assert!(!created_second);
        assert_eq!(merged.request_id, first.request_id);
        assert_eq!(merged.report_count, 2);
        assert_eq!(merged.reporters, vec!["p1:explicit", "global:ceo"]);
        assert_eq!(merged.evidence_refs, vec!["task-101", "log:line-42"]);

        let persisted = store.list_requests(None, 20).unwrap();
        assert_eq!(persisted.len(), 1);
        assert!(store.path().exists());
    }

    #[test]
    fn triage_only_allowed_in_pending_and_gate1_transitions_enforce_fsm() {
        let guard = TempDirGuard::new("ha-upg-fsm");
        let store = UpgradeInboxStore::new(&guard.0);

        let (req, _) = store
            .submit_request(
                "p1:explicit",
                "ha-ui",
                "Fix sidebar wrap",
                "Keep badges aligned",
                &["crates/ha-ui/src/lib.rs:10".into()],
                None,
            )
            .unwrap();
        assert_eq!(req.category, "low_risk_plugin");

        let triaged = store
            .attach_triage(&req.request_id, "CSS flex wrap issue only", Some("low_risk_plugin"))
            .unwrap();
        assert_eq!(triaged.status, UpgradeInboxStatus::PendingApproval);
        assert_eq!(triaged.triage_summary.as_deref(), Some("CSS flex wrap issue only"));

        let approved = store.approve_request(&req.request_id, true, "human").unwrap();
        assert_eq!(approved.status, UpgradeInboxStatus::Approved);
        assert!(approved.auto_promote_low_risk);
        assert_eq!(
            approved.worktree_hint.as_deref(),
            Some(format!("upgrade-{}", req.request_id).as_str())
        );
        assert_eq!(approved.decided_by.as_deref(), Some("human"));
        assert!(approved.approved_at_ms.is_some());

        // Triage must fail outside PendingApproval.
        assert!(store
            .attach_triage(&req.request_id, "Late triage", None)
            .is_err());

        let in_prog = store.mark_in_progress(&req.request_id).unwrap();
        assert_eq!(in_prog.status, UpgradeInboxStatus::InProgress);
        // FSM admits InProgress + Reject -> PendingApproval.
        let sent_back = store.reject_request(&req.request_id, Some("needs rework"), "human").unwrap();
        assert_eq!(sent_back.status, UpgradeInboxStatus::PendingApproval);
        // Re-approve and advance to Approved; Approved + Reject is disallowed by FSM.
        let reapproved = store.approve_request(&req.request_id, true, "human").unwrap();
        assert_eq!(reapproved.status, UpgradeInboxStatus::Approved);
        assert!(store.reject_request(&req.request_id, Some("invalid"), "human").is_err());
        let in_prog = store.mark_in_progress(&req.request_id).unwrap();
        assert_eq!(in_prog.status, UpgradeInboxStatus::InProgress);

        let rehearsed = store
            .mark_rehearsal_passed(&req.request_id, "rcpt-001")
            .unwrap();
        assert_eq!(rehearsed.status, UpgradeInboxStatus::RehearsalPassed);
        assert_eq!(rehearsed.rehearsal_receipt_id.as_deref(), Some("rcpt-001"));

        let done = store.mark_completed(&req.request_id).unwrap();
        assert_eq!(done.status, UpgradeInboxStatus::Completed);

        // Separate rejection flow.
        let (req2, _) = store
            .submit_request(
                "p2:implicit",
                "kernel-ota",
                "Drop WAL sync",
                "Unsafe perf hack",
                &["bench-1".into()],
                None,
            )
            .unwrap();
        assert_eq!(req2.category, "kernel_ota");
        let rej = store
            .reject_request(&req2.request_id, Some("Violates durability"), "human")
            .unwrap();
        assert_eq!(rej.status, UpgradeInboxStatus::Rejected);
        assert_eq!(rej.reject_reason.as_deref(), Some("Violates durability"));
        assert!(store.approve_request(&req2.request_id, false, "human").is_err());
    }
}
