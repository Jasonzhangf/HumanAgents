//! S3 3-Tier Structured Soft-Confirmation Learning (`learned-permissions.json`) with
//! One-Strike Revocation (`memory-audit/policy-mutations.jsonl`) and S2 Patrol/AutoHeal
//! Deterministic Trigger Deduplication.
//!
//! Governance mode: soft permission memory only. Learned scopes are injected as advisory
//! prompt hints to reduce repeated confirmations; they never bypass sandbox, host-safety,
//! sensitive-path, or explicit runtime approval gates.

use crate::KernelRuntime;
use ha_operators::fsm::{
    evaluate_learned_permission_transition, lookup_permission_learning_tier,
    LearnedPermissionEvent, LearnedPermissionStatus, PermissionLearningTier, SoftConfirmClass,
};
use ha_types::TaskSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LearnedPermissionRecord {
    pub key: String,
    pub project_id: String,
    pub confirm_class: String,
    pub canonical_target_prefix: String,
    /// `"candidate"` | `"active"` | `"revoked"`
    pub status: LearnedPermissionStatus,
    pub consecutive_approvals: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_by: Option<String>,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LearnedPermissionsDoc {
    #[serde(default)]
    pub entries: BTreeMap<String, LearnedPermissionRecord>,
    #[serde(default)]
    pub patrol_trigger_dedupe: BTreeMap<String, i64>,
    #[serde(default)]
    pub correlated_failure_signatures: BTreeMap<String, BTreeMap<String, i64>>,
    #[serde(default)]
    pub correlated_breaker_alerted: BTreeMap<String, i64>,
}

fn normalize_target_prefix(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('`').trim_matches('"').trim_matches('\'');
    if !trimmed.starts_with('/') || trimmed == "/" {
        return None;
    }
    let path = std::path::Path::new(trimmed);
    let prefix_path = if path.is_file()
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| !e.is_empty())
    {
        path.parent().unwrap_or(path)
    } else {
        path
    };
    let clean = prefix_path.to_string_lossy().trim_end_matches('/').to_string();
    (!clean.is_empty() && clean != "/").then_some(clean)
}

fn extract_outside_path_from_snapshot(
    snap: &TaskSnapshot,
    granted_outside_path: Option<&str>,
) -> Option<String> {
    if let Some(gp) = granted_outside_path.and_then(normalize_target_prefix) {
        return Some(gp);
    }
    let ws_cwd = snap
        .workspace_cwd
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .trim_end_matches('/');
    let is_outside_ws = |candidate: &str| -> bool {
        ws_cwd.is_empty()
            || (candidate != ws_cwd && !candidate.starts_with(&format!("{ws_cwd}/")))
    };
    for scope in &snap.write_scope {
        if let Some(norm) = normalize_target_prefix(scope) {
            if is_outside_ws(&norm) {
                return Some(norm);
            }
        }
    }
    if let Some(ap) = snap.pending_approval.as_ref() {
        for token in ap.reason.split(|c: char| {
            c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '(' | ')' | '（' | '）' | '，' | '。' | ',' | ';')
        }) {
            if token.starts_with('/') && token.len() > 3 {
                if let Some(norm) = normalize_target_prefix(token) {
                    if is_outside_ws(&norm) {
                        return Some(norm);
                    }
                }
            }
        }
    }
    None
}

fn note_requests_remember_for_project(note: Option<&str>) -> bool {
    let Some(raw) = note.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    raw.contains("记住")
        || raw.contains("以后不用再问")
        || raw.contains("本工作区免确认")
        || lower.contains("remember for project")
        || lower.contains("remember_for_project")
        || lower.contains("always allow")
}

impl KernelRuntime {
    pub(crate) fn learned_permissions_path(&self) -> PathBuf {
        self.config
            .data_root
            .join("security")
            .join("learned-permissions.json")
    }

    pub(crate) fn policy_mutations_audit_path(&self) -> PathBuf {
        self.config
            .data_root
            .join("memory-audit")
            .join("policy-mutations.jsonl")
    }

    fn append_policy_mutation_audit(&self, kind: &str, fields: BTreeMap<String, Value>) {
        let audit_path = self.policy_mutations_audit_path();
        if let Some(parent) = audit_path.parent() {
            if let Err(err) = ha_types::atomic_fs::ensure_dir(parent) {
                eprintln!(
                    "[ha-runtime][learned-permissions] failed to create audit dir {}: {err}",
                    parent.display()
                );
            }
        }
        if let Err(err) = self.store.append(&audit_path, kind, fields) {
            eprintln!(
                "[ha-runtime][learned-permissions] failed to append {kind} to {}: {err}",
                audit_path.display()
            );
        }
    }

    /// Records a human approval against `PERMISSION_LEARNING_TIER_TABLE`:
    /// - Tier-2 (`blocked_capability.is_some()`) is never learnable.
    /// - Tier-1 (`CrossWorkspaceWrite`) promotes to `"active"` (90d sliding TTL) on explicit
    ///   `remember_for_project` / approval note opt-in OR `2` consecutive human approvals.
    pub fn record_human_approval_for_learning(
        &self,
        snap: &TaskSnapshot,
        granted_outside_path: Option<&str>,
        note: Option<&str>,
        remember_for_project: bool,
    ) -> Option<LearnedPermissionRecord> {
        let project_id = snap
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        if snap
            .pending_approval
            .as_ref()
            .and_then(|a| a.blocked_capability)
            .is_some()
        {
            let redline_rule = lookup_permission_learning_tier(SoftConfirmClass::CatastrophicRedline);
            if redline_rule.tier == PermissionLearningTier::NeverLearnable {
                return None;
            }
        }
        let target_prefix = extract_outside_path_from_snapshot(snap, granted_outside_path)?;
        let confirm_class = SoftConfirmClass::CrossWorkspaceWrite;
        let tier_rule = lookup_permission_learning_tier(confirm_class);
        if tier_rule.tier != PermissionLearningTier::LearnableScoped {
            return None;
        }
        let explicit_remember = remember_for_project || note_requests_remember_for_project(note);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let ttl_ms = (tier_rule.sliding_ttl_days as i64).saturating_mul(86_400_000);
        let key = format!("{}::{}::{}", project_id, confirm_class.as_str(), target_prefix);

        let path = self.learned_permissions_path();
        if let Some(parent) = path.parent() {
            if let Err(err) = ha_types::atomic_fs::ensure_dir(parent) {
                eprintln!(
                    "[ha-runtime][learned-permissions] failed to create permission dir {}: {err}",
                    parent.display()
                );
            }
        }
        let mut promoted_audit: Option<(LearnedPermissionRecord, &'static str)> = None;
        let out = ha_store::mutate_json_document(&path, |doc: &mut LearnedPermissionsDoc| {
            let rec = doc.entries.entry(key.clone()).or_insert_with(|| LearnedPermissionRecord {
                key: key.clone(),
                project_id: project_id.to_string(),
                confirm_class: confirm_class.as_str().to_string(),
                canonical_target_prefix: target_prefix.clone(),
                status: LearnedPermissionStatus::Candidate,
                consecutive_approvals: 0,
                promoted_by: None,
                updated_at_ms: now_ms,
                expires_at_ms: None,
                revoked_reason: None,
            });
            rec.consecutive_approvals = rec.consecutive_approvals.saturating_add(1);
            rec.updated_at_ms = now_ms;
            rec.revoked_reason = None;
            let should_promote = explicit_remember
                || rec.consecutive_approvals >= tier_rule.consecutive_approvals_to_promote.max(1);
            if should_promote {
                let via = if explicit_remember {
                    "explicit_remember"
                } else {
                    "consecutive_approvals"
                };
                if let Some(next_status) = evaluate_learned_permission_transition(
                    rec.status,
                    LearnedPermissionEvent::ApprovePromote,
                ) {
                    rec.status = next_status;
                    rec.promoted_by = Some(via.to_string());
                    rec.expires_at_ms = Some(now_ms.saturating_add(ttl_ms));
                    promoted_audit = Some((rec.clone(), via));
                }
            }
            (true, rec.clone())
        })
        .ok();

        if let Some((rec, via)) = promoted_audit {
            self.append_policy_mutation_audit(
                "policy.learned_promoted",
                BTreeMap::from([
                    ("projectId".into(), json!(rec.project_id)),
                    ("confirmClass".into(), json!(rec.confirm_class)),
                    ("canonicalTargetPrefix".into(), json!(rec.canonical_target_prefix)),
                    ("promotedBy".into(), json!(via)),
                    ("consecutiveApprovals".into(), json!(rec.consecutive_approvals)),
                    ("expiresAtMs".into(), json!(rec.expires_at_ms)),
                    ("sourceTaskId".into(), json!(snap.task_id)),
                ]),
            );
        }
        out
    }

    /// Resets any candidate approval streaks (and revokes matching target scope) when a human rejects an approval.
    pub fn record_human_rejection_for_learning(&self, snap: &TaskSnapshot) {
        let Some(project_id) = snap
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let path = self.learned_permissions_path();
        if !path.exists() {
            return;
        }
        let target_opt = extract_outside_path_from_snapshot(snap, None);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mutated = ha_store::mutate_json_document(&path, |doc: &mut LearnedPermissionsDoc| {
            let mut dirty = false;
            for rec in doc.entries.values_mut() {
                if rec.project_id != project_id {
                    continue;
                }
                if rec.status == LearnedPermissionStatus::Candidate
                    && rec.consecutive_approvals > 0
                {
                    rec.consecutive_approvals = 0;
                    rec.updated_at_ms = now_ms;
                    dirty = true;
                } else if target_opt
                    .as_deref()
                    .is_some_and(|tp| tp.starts_with(&rec.canonical_target_prefix))
                {
                    if let Some(next_status) = evaluate_learned_permission_transition(
                        rec.status,
                        LearnedPermissionEvent::HumanRejectTargetMatch,
                    ) {
                        rec.status = next_status;
                        rec.consecutive_approvals = 0;
                        rec.expires_at_ms = None;
                        rec.revoked_reason = Some("human_rejected".to_string());
                        rec.updated_at_ms = now_ms;
                        dirty = true;
                    }
                }
            }
            (dirty, ())
        });
        if let Err(err) = mutated {
            eprintln!(
                "[ha-runtime][learned-permissions] failed to persist rejection reset for {}: {err}",
                path.display()
            );
        }
    }

    /// Returns active, non-expired `(confirm_class, canonical_target_prefix)` exemptions for `project_id`.
    pub fn active_pre_confirmed_scopes_for_project(
        &self,
        project_id: &str,
        now_ms: i64,
    ) -> Vec<(String, String)> {
        let path = self.learned_permissions_path();
        if !path.exists() {
            return Vec::new();
        }
        let doc: LearnedPermissionsDoc = ha_store::read_json_document(&path)
            .ok()
            .flatten()
            .unwrap_or_default();
        doc.entries
            .values()
            .filter(|rec| {
                rec.project_id == project_id
                    && rec.status == LearnedPermissionStatus::Active
                    && rec.expires_at_ms.is_none_or(|exp| exp > now_ms)
            })
            .map(|rec| (rec.confirm_class.clone(), rec.canonical_target_prefix.clone()))
            .collect()
    }

    /// One-Strike Revocation: immediately revokes all learned exemptions and candidate streaks
    /// for `project_id` on task failure/stop, checkpoint rollback, or `needsUserCorrection=true`.
    pub fn revoke_project_learned_permissions_one_strike(
        &self,
        project_id: &str,
        trigger_reason: &str,
        source_task_id: Option<&str>,
    ) -> usize {
        let pid = project_id.trim();
        if pid.is_empty() {
            return 0;
        }
        let path = self.learned_permissions_path();
        if !path.exists() {
            return 0;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut revoked_keys: Vec<String> = Vec::new();
        let count = ha_store::mutate_json_document(&path, |doc: &mut LearnedPermissionsDoc| {
            let mut n = 0usize;
            for rec in doc.entries.values_mut() {
                let eligible = rec.status == LearnedPermissionStatus::Active
                    || (rec.status == LearnedPermissionStatus::Candidate
                        && rec.consecutive_approvals > 0);
                if rec.project_id == pid && eligible {
                    if let Some(next_status) = evaluate_learned_permission_transition(
                        rec.status,
                        LearnedPermissionEvent::OneStrikeRevoke,
                    ) {
                        rec.status = next_status;
                        rec.consecutive_approvals = 0;
                        rec.expires_at_ms = None;
                        rec.revoked_reason = Some(trigger_reason.to_string());
                        rec.updated_at_ms = now_ms;
                        revoked_keys.push(rec.key.clone());
                        n += 1;
                    }
                }
            }
            (n > 0, n)
        })
        .unwrap_or(0);

        if count > 0 {
            self.append_policy_mutation_audit(
                "policy.learned_revoked_one_strike",
                BTreeMap::from([
                    ("projectId".into(), json!(pid)),
                    ("reason".into(), json!(trigger_reason)),
                    ("revokedCount".into(), json!(count)),
                    ("revokedKeys".into(), json!(revoked_keys)),
                    ("sourceTaskId".into(), json!(source_task_id)),
                ]),
            );
        }
        count
    }

    /// S2 Deterministic `(project_id, trigger_kind, root_evidence_key)` cooldown deduplication
    /// for autonomous Patrol / `autoHealBugs` dispatches.
    pub fn should_admit_patrol_or_autoheal_trigger(
        &self,
        project_id: &str,
        trigger_kind: &str,
        root_evidence_key: &str,
        cooldown_secs: u64,
        now_ms: i64,
    ) -> bool {
        let cooldown_ms = (cooldown_secs.max(1) as i64).saturating_mul(1_000);
        let dedupe_key = format!(
            "{}::{}::{}",
            project_id.trim(),
            trigger_kind.trim(),
            root_evidence_key.trim()
        );
        let path = self.learned_permissions_path();
        if let Some(parent) = path.parent() {
            if let Err(err) = ha_types::atomic_fs::ensure_dir(parent) {
                eprintln!(
                    "[ha-runtime][learned-permissions] failed to create permission dir {}: {err}",
                    parent.display()
                );
            }
        }
        ha_store::mutate_json_document(&path, |doc: &mut LearnedPermissionsDoc| {
            let cutoff_ms = now_ms.saturating_sub(86_400_000);
            doc.patrol_trigger_dedupe.retain(|_, ts| *ts >= cutoff_ms);
            if let Some(&last_ms) = doc.patrol_trigger_dedupe.get(&dedupe_key) {
                if now_ms.saturating_sub(last_ms) < cooldown_ms {
                    return (false, false);
                }
            }
            if doc.patrol_trigger_dedupe.len() >= 512 {
                if let Some(oldest_key) = doc
                    .patrol_trigger_dedupe
                    .iter()
                    .min_by_key(|(_, ts)| **ts)
                    .map(|(k, _)| k.clone())
                {
                    doc.patrol_trigger_dedupe.remove(&oldest_key);
                }
            }
            doc.patrol_trigger_dedupe.insert(dedupe_key, now_ms);
            (true, true)
        })
        .unwrap_or(true)
    }

    /// S5 Cross-Project Correlated Failure Breaker (`CORRELATED_FAILURE_BREAKER_TABLE`, 180s window):
    /// records a normalized infrastructure/provider failure signature for `project_id`.
    /// When `>= 2` distinct non-global projects hit the same signature within `180s`, trips the
    /// correlated breaker and emits one deduplicated P0 alert to `global:ceo`.
    pub fn record_project_infra_failure_signature(
        &self,
        project_id: &str,
        signature: &str,
        now_ms: i64,
    ) -> bool {
        let pid = ha_types::canonical_project_id(project_id.trim());
        let sig = signature.trim();
        if pid.is_empty() || ha_types::is_global_project(pid) || sig.is_empty() {
            return false;
        }
        let window_ms =
            (ha_operators::fsm::CORRELATED_FAILURE_BREAKER_WINDOW_SECS as i64).saturating_mul(1_000);
        let path = self.learned_permissions_path();
        if let Some(parent) = path.parent() {
            if let Err(err) = ha_types::atomic_fs::ensure_dir(parent) {
                eprintln!(
                    "[ha-runtime][learned-permissions] failed to create permission dir {}: {err}",
                    parent.display()
                );
            }
        }
        let mut newly_alerted_projects: Option<Vec<String>> = None;
        let tripped = ha_store::mutate_json_document(&path, |doc: &mut LearnedPermissionsDoc| {
            let cutoff = now_ms.saturating_sub(window_ms);
            doc.correlated_failure_signatures.retain(|_, proj_map| {
                proj_map.retain(|_, ts| *ts >= cutoff);
                !proj_map.is_empty()
            });
            doc.correlated_breaker_alerted
                .retain(|_, ts| *ts >= cutoff);
            let proj_map = doc
                .correlated_failure_signatures
                .entry(sig.to_string())
                .or_default();
            proj_map.insert(pid.to_string(), now_ms);
            let rule = ha_operators::fsm::evaluate_correlated_failure_breaker(proj_map.len());
            if rule.trip_breaker && !doc.correlated_breaker_alerted.contains_key(sig) {
                doc.correlated_breaker_alerted.insert(sig.to_string(), now_ms);
                newly_alerted_projects = Some(proj_map.keys().cloned().collect());
            }
            (true, rule.trip_breaker)
        })
        .unwrap_or(false);

        if let Some(affected_projects) = newly_alerted_projects {
            let joined = affected_projects.join(", ");
            if let Err(err) = self.enqueue_inbox_item(crate::inbox::InboxEnqueueInput {
                target_agent_key: ha_types::DEFAULT_CEO_AGENT_KEY.to_string(),
                project_id: Some(ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()),
                category: ha_types::InboxCategory::Task,
                priority: ha_types::InboxPriority::P0,
                title: format!("跨项目同源基础设施故障熔断：{sig}"),
                summary: format!(
                    "180s 窗口内 {count} 个项目（{joined}）命中同一底层故障签名 `{sig}`；已自动暂停受影响工作区的 autoHealBugs 自动派单与后台跨项目自发建票风暴，等待底层恢复。",
                    count = affected_projects.len()
                ),
                source: "correlated-failure-breaker".to_string(),
                dedupe_key: Some(format!("correlated-breaker:{sig}")),
                ref_task_id: None,
                ref_ticket_id: None,
            }) {
                eprintln!(
                    "[ha-runtime][learned-permissions] failed to enqueue correlated-failure alert for {sig}: {err}"
                );
            }
        }
        tripped
    }

    /// Queries whether `project_id` is currently inside an active 180s cross-project correlated
    /// failure breaker window, returning `Some((signature, affected_projects))` when tripped.
    pub fn active_correlated_failure_breaker_for_project(
        &self,
        project_id: &str,
        now_ms: i64,
    ) -> Option<(String, Vec<String>)> {
        let pid = ha_types::canonical_project_id(project_id.trim());
        if pid.is_empty() || ha_types::is_global_project(pid) {
            return None;
        }
        let path = self.learned_permissions_path();
        if !path.exists() {
            return None;
        }
        let doc: LearnedPermissionsDoc = ha_store::read_json_document(&path)
            .ok()
            .flatten()
            .unwrap_or_default();
        let window_ms =
            (ha_operators::fsm::CORRELATED_FAILURE_BREAKER_WINDOW_SECS as i64).saturating_mul(1_000);
        let cutoff = now_ms.saturating_sub(window_ms);
        for (sig, proj_map) in &doc.correlated_failure_signatures {
            let active_projs: Vec<String> = proj_map
                .iter()
                .filter(|(_, ts)| **ts >= cutoff)
                .map(|(k, _)| k.clone())
                .collect();
            let rule = ha_operators::fsm::evaluate_correlated_failure_breaker(active_projs.len());
            if rule.trip_breaker && active_projs.iter().any(|p| p == pid) {
                return Some((sig.clone(), active_projs));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use std::sync::Arc;

    fn make_test_runtime(name: &str) -> (Arc<KernelRuntime>, tempfile::TempDir) {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix(&format!("ha-learned-perm-{name}-"))
            .tempdir_in(temp_root)
            .expect("create learned-perm test tempdir");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, true), tmp)
    }

    fn make_task_snap(project_id: &str, ws_cwd: &str) -> TaskSnapshot {
        let now = chrono::Utc::now().to_rfc3339();
        serde_json::from_value(json!({
            "taskId": "task-lp-1",
            "title": "learned perm test",
            "directive": "d",
            "projectId": project_id,
            "workspaceCwd": ws_cwd,
            "ownerEpoch": 1,
            "status": "waiting",
            "createdAt": now,
            "updatedAt": now
        }))
        .expect("TaskSnapshot fixture")
    }

    #[test]
    fn approval_promotes_via_table_and_preserves_wire_json() {
        let (rt, _tmp) = make_test_runtime("promote");
        let snap = make_task_snap("proj-lp", "/ws/main");

        let first = rt
            .record_human_approval_for_learning(&snap, Some("/external/shared/a.rs"), None, false)
            .expect("first approval");
        assert_eq!(first.status, LearnedPermissionStatus::Candidate);
        assert_eq!(first.consecutive_approvals, 1);

        let second = rt
            .record_human_approval_for_learning(&snap, Some("/external/shared/b.rs"), None, false)
            .expect("second approval");
        assert_eq!(second.status, LearnedPermissionStatus::Active);
        assert_eq!(second.consecutive_approvals, 2);

        let raw = std::fs::read_to_string(rt.learned_permissions_path()).expect("read json");
        let parsed: Value = serde_json::from_str(&raw).expect("parse json");
        assert_eq!(parsed["entries"][&second.key]["status"], "active");

        let active = rt.active_pre_confirmed_scopes_for_project(
            "proj-lp",
            second.updated_at_ms.saturating_add(1_000),
        );
        assert_eq!(
            active,
            vec![("cross_workspace_write".to_string(), "/external/shared".to_string())]
        );
    }

    #[test]
    fn rejection_and_one_strike_revoke_via_table() {
        let (rt, _tmp) = make_test_runtime("revoke");
        let snap_active = make_task_snap("proj-lp", "/ws/main");
        let promoted = rt
            .record_human_approval_for_learning(
                &snap_active,
                Some("/external/dir-a/file.rs"),
                None,
                true,
            )
            .expect("explicit promote");
        assert_eq!(promoted.status, LearnedPermissionStatus::Active);

        // Rejection matching target revokes active entry.
        let mut snap_reject = make_task_snap("proj-lp", "/ws/main");
        snap_reject.write_scope = vec!["/external/dir-a/other.rs".to_string()];
        rt.record_human_rejection_for_learning(&snap_reject);

        let raw = std::fs::read_to_string(rt.learned_permissions_path()).expect("read json");
        let parsed: Value = serde_json::from_str(&raw).expect("parse json");
        assert_eq!(parsed["entries"][&promoted.key]["status"], "revoked");
        assert_eq!(
            parsed["entries"][&promoted.key]["revokedReason"],
            "human_rejected"
        );

        // Candidate with approval streak is revoked by one-strike.
        let cand = rt
            .record_human_approval_for_learning(
                &snap_active,
                Some("/external/dir-b/file.rs"),
                None,
                false,
            )
            .expect("candidate");
        assert_eq!(cand.status, LearnedPermissionStatus::Candidate);

        let revoked_count =
            rt.revoke_project_learned_permissions_one_strike("proj-lp", "task_failed", Some("t1"));
        assert_eq!(revoked_count, 1);
        assert_eq!(
            rt.revoke_project_learned_permissions_one_strike("proj-lp", "task_failed", Some("t1")),
            0
        );
    }

    #[test]
    fn legacy_string_status_json_round_trips() {
        let (rt, _tmp) = make_test_runtime("legacy");
        let path = rt.learned_permissions_path();
        ha_types::atomic_fs::ensure_dir(path.parent().unwrap()).unwrap();
        let future_ms = chrono::Utc::now().timestamp_millis() + 86_400_000;
        let legacy = json!({
            "entries": {
                "proj-lp::cross_workspace_write::/ext/ok": {
                    "key": "proj-lp::cross_workspace_write::/ext/ok",
                    "projectId": "proj-lp",
                    "confirmClass": "cross_workspace_write",
                    "canonicalTargetPrefix": "/ext/ok",
                    "status": "active",
                    "consecutiveApprovals": 2,
                    "updatedAtMs": future_ms - 1000,
                    "expiresAtMs": future_ms
                },
                "proj-lp::cross_workspace_write::/ext/rev": {
                    "key": "proj-lp::cross_workspace_write::/ext/rev",
                    "projectId": "proj-lp",
                    "confirmClass": "cross_workspace_write",
                    "canonicalTargetPrefix": "/ext/rev",
                    "status": "revoked",
                    "consecutiveApprovals": 0,
                    "updatedAtMs": future_ms - 1000
                }
            }
        });
        std::fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();
        let active = rt.active_pre_confirmed_scopes_for_project("proj-lp", future_ms - 500);
        assert_eq!(
            active,
            vec![("cross_workspace_write".to_string(), "/ext/ok".to_string())]
        );
    }
}
