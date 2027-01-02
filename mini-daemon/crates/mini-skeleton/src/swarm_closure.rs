//! Wave 1 Swarm Closure engine (`rel-mini-0.2.30`):
//! - Declarative `REVIEW_VERDICT_POLICY_TABLE` (`appsdk_table_engine::find_rule`)
//! - Real Board `@mention` wakeup without self-wake or board recursion
//! - Structured `ReviewReceipt` persistence on both reviewer & reviewed tasks
//! - Wired 16-case completion routing with `ReadyForReview` verifier parking and rework wake

use crate::projection::is_task_archived;
use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_rfc3339};
use mini_config::{BoardEntry, BoardLane, ReviewReceipt, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Declarative rule mapping a lowercase review verdict token to its canonical verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewVerdictRule {
    pub raw: &'static str,
    pub canonical: &'static str,
    pub verdict_ok: bool,
}

// @table:decisions object=ReviewVerdictRule module=swarm_closure
pub const REVIEW_VERDICT_POLICY_TABLE: &[ReviewVerdictRule] = &[
    ReviewVerdictRule { raw: "pass", canonical: "pass", verdict_ok: true },
    ReviewVerdictRule { raw: "approved", canonical: "pass", verdict_ok: true },
    ReviewVerdictRule { raw: "approve", canonical: "pass", verdict_ok: true },
    ReviewVerdictRule { raw: "ok", canonical: "pass", verdict_ok: true },
    ReviewVerdictRule { raw: "verified", canonical: "pass", verdict_ok: true },
    ReviewVerdictRule { raw: "lgtm", canonical: "pass", verdict_ok: true },
    ReviewVerdictRule { raw: "rework", canonical: "rework", verdict_ok: false },
    ReviewVerdictRule { raw: "reject", canonical: "rework", verdict_ok: false },
    ReviewVerdictRule { raw: "rejected", canonical: "rework", verdict_ok: false },
    ReviewVerdictRule { raw: "fail", canonical: "rework", verdict_ok: false },
    ReviewVerdictRule { raw: "failed", canonical: "rework", verdict_ok: false },
    ReviewVerdictRule { raw: "changes_requested", canonical: "rework", verdict_ok: false },
];

/// Normalize a raw verdict string using `REVIEW_VERDICT_POLICY_TABLE`.
pub fn normalize_review_verdict(raw: &str) -> Option<(&'static str, bool)> {
    let key = raw.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    appsdk_table_engine::find_rule(REVIEW_VERDICT_POLICY_TABLE, |r| r.raw == key.as_str())
        .ok()
        .flatten()
        .map(|r| (r.canonical, r.verdict_ok))
}

fn short_role(agent_key: &str) -> &str {
    let trimmed = agent_key.trim();
    trimmed
        .rsplit_once(':')
        .map(|(_, role)| role.trim())
        .filter(|role| !role.is_empty())
        .unwrap_or(trimmed)
}

fn agent_project_prefix(agent_key: &str) -> Option<&str> {
    agent_key
        .trim()
        .rsplit_once(':')
        .map(|(proj, _)| proj.trim())
        .filter(|proj| !proj.is_empty())
}

fn is_terminal_or_archived(task: &TaskSnapshot) -> bool {
    let archived = is_task_archived(task);
    if archived {
        return true;
    }
    matches!(
        mini_operators::classify_board_lane(task.status, archived),
        Ok(BoardLane::Completed | BoardLane::Archived)
    )
}

fn non_empty_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn is_same_author(target: &str, author: &str) -> bool {
    if target.eq_ignore_ascii_case(author) {
        return true;
    }
    let same_proj = match (agent_project_prefix(target), agent_project_prefix(author)) {
        (Some(tp), Some(ap)) => tp.eq_ignore_ascii_case(ap),
        _ => true,
    };
    same_proj && short_role(target).eq_ignore_ascii_case(short_role(author))
}

fn task_owned_by_target(task: &TaskSnapshot, target: &str) -> bool {
    let owner = task.current_owner.trim();
    let agent_key = task
        .extra
        .get("agentKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if owner.eq_ignore_ascii_case(target) || agent_key.eq_ignore_ascii_case(target) {
        return true;
    }
    let target_proj = agent_project_prefix(target);
    let task_proj = task
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let proj_matches = match (target_proj, task_proj) {
        (Some(tp), Some(kp)) => tp.eq_ignore_ascii_case(kp),
        (None, _) => true,
        _ => false,
    };
    if !proj_matches {
        return false;
    }
    let target_role = short_role(target);
    (!owner.is_empty() && short_role(owner).eq_ignore_ascii_case(target_role))
        || (!agent_key.is_empty() && short_role(agent_key).eq_ignore_ascii_case(target_role))
}

fn is_wake_candidate(task: &TaskSnapshot, from_task_id: Option<&str>) -> bool {
    !is_terminal_or_archived(task)
        && from_task_id != Some(task.task_id.as_str())
        && task.pending_ask.is_none()
        && task.pending_approval.is_none()
}

fn find_wake_target_task(
    tasks: &BTreeMap<String, TaskSnapshot>,
    target: &str,
    scope_key: &str,
    root_task_id: &str,
    from_task_id: Option<&str>,
) -> Option<String> {
    if !root_task_id.trim().is_empty() {
        if let Some(root_task) = tasks.get(root_task_id) {
            if is_wake_candidate(root_task, from_task_id) && task_owned_by_target(root_task, target) {
                return Some(root_task.task_id.clone());
            }
        }
    }
    let target_proj = agent_project_prefix(target);
    let mut candidates: Vec<&TaskSnapshot> = tasks
        .values()
        .filter(|t| is_wake_candidate(t, from_task_id))
        .filter(|t| task_owned_by_target(t, target))
        .filter(|t| {
            scope_key == "global"
                || t.project_id.as_deref() == Some(scope_key)
                || target_proj.is_some_and(|tp| t.project_id.as_deref() == Some(tp))
        })
        .collect();
    candidates.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.task_id.cmp(&a.task_id))
    });
    candidates.first().map(|t| t.task_id.clone())
}

/// Wake real tasks for explicit board `@mentions` with zero self-wake and zero recursion.
pub(crate) fn wake_mentioned_board_targets(
    rt: &MiniRuntime,
    saved: &BoardEntry,
    scope_key: &str,
    woken_agents: &[String],
) {
    if woken_agents.is_empty() {
        return;
    }
    let author_key = saved.author_agent_key.trim();
    let tasks = rt.store.snapshot().tasks.clone();
    let mut woken_task_ids = BTreeSet::new();
    let mut seen_targets = BTreeSet::new();

    for raw_target in woken_agents {
        let target = raw_target.trim();
        if target.is_empty() || !seen_targets.insert(target.to_ascii_lowercase()) {
            continue;
        }
        if !author_key.is_empty() && is_same_author(target, author_key) {
            continue;
        }
        let Some(tid) = find_wake_target_task(
            &tasks,
            target,
            scope_key,
            &saved.root_task_id,
            saved.from_task_id.as_deref(),
        ) else {
            continue;
        };
        if !woken_task_ids.insert(tid.clone()) {
            continue;
        }
        let wake_msg = format!(
            "[board:{} seq={}] from @{} (root={}): {}",
            saved.kind, saved.seq, author_key, saved.root_task_id, saved.body
        );
        if let Err(err) =
            rt.send_task_message_inner(&tid, &wake_msg, true, Some(author_key), false)
        {
            log_warn(&format!("wake board mention {target} -> {tid}"), err);
        }
    }
}

/// Stash `turn.end` review metadata on `task.extra["lastTurnEndReview"]` for settlement.
pub fn stash_turn_end_review(rt: &MiniRuntime, task_id: &str, args: &Value) {
    let has_review = non_empty_str(args, "reviewVerdict").is_some()
        || non_empty_str(args, "reviewedTaskId").is_some()
        || non_empty_str(args, "reportPath").is_some();
    if !has_review {
        return;
    }
    let Some(mut task) = rt.store.snapshot().tasks.get(task_id).cloned() else {
        return;
    };
    let mut payload = serde_json::Map::new();
    for key in ["reviewVerdict", "reviewedTaskId", "reportPath", "summary"] {
        if let Some(val) = non_empty_str(args, key) {
            payload.insert(key.to_string(), json!(val));
        }
    }
    let review_val = Value::Object(payload);
    if let Err(err) = rt.store.append_journal_entry(
        task_id,
        "task.updated",
        BTreeMap::from([("lastTurnEndReview".to_string(), review_val.clone())]),
    ) {
        log_warn(&format!("append lastTurnEndReview for {task_id}"), err);
        return;
    }
    task.extra
        .insert("lastTurnEndReview".to_string(), review_val);
    rt.store.update_task_in_memory(task);
}

fn receipt_to_journal_map(receipt: &ReviewReceipt) -> BTreeMap<String, Value> {
    match serde_json::to_value(receipt) {
        Ok(Value::Object(map)) => map.into_iter().collect(),
        _ => BTreeMap::from([
            ("receiptId".to_string(), json!(receipt.receipt_id)),
            ("verdict".to_string(), json!(receipt.verdict)),
            ("summary".to_string(), json!(receipt.summary)),
        ]),
    }
}

fn append_receipt_to_task(
    rt: &MiniRuntime,
    task_id: &str,
    fallback: Option<&TaskSnapshot>,
    receipt: &ReviewReceipt,
    journal_data: BTreeMap<String, Value>,
    mark_reviewer_pending: bool,
) {
    let task_opt = rt
        .store
        .snapshot()
        .tasks
        .get(task_id)
        .cloned()
        .or_else(|| fallback.cloned());
    let Some(mut task) = task_opt else {
        return;
    };
    task.review_receipts.push(receipt.clone());
    if mark_reviewer_pending {
        task.extra.insert(
            "lastRecordedReviewReceipt".to_string(),
            json!({
                "receiptId": receipt.receipt_id,
                "verdict": receipt.verdict,
                "reviewedTaskId": receipt.reviewed_task_id,
                "summary": receipt.summary,
                "reportPath": receipt.report_path,
            }),
        );
    }
    task.updated_at = receipt.issued_at.clone();
    if let Err(err) = rt
        .store
        .append_journal_entry(&task.task_id, "review.receipt", journal_data)
    {
        log_warn(&format!("append review.receipt for {}", task.task_id), err);
        return;
    }
    rt.store.update_task_in_memory(task.clone());
    rt.publish_task_updated_inline(&task);
}

/// Persist a structured `ReviewReceipt` on both reviewer and reviewed tasks (plus journal entries).
pub fn record_review_receipt(
    rt: &MiniRuntime,
    reviewer_task: &TaskSnapshot,
    verdict_raw: &str,
    reviewed_task_id: Option<&str>,
    summary: &str,
    report_path: Option<&str>,
) -> Result<ReviewReceipt, String> {
    let (canonical_verdict, _ok) = normalize_review_verdict(verdict_raw)
        .ok_or_else(|| format!("unknown review verdict: {verdict_raw}"))?;
    let reviewed_tid = reviewed_task_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let report = report_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let reviewed_snap = reviewed_tid.and_then(|tid| rt.store.snapshot().tasks.get(tid).cloned());
    let reviewed_delivery_version = reviewed_snap
        .as_ref()
        .and_then(|t| t.extra.get("deliveryVersion").and_then(Value::as_u64));
    let receipt = ReviewReceipt {
        receipt_id: format!("rcpt-{}", uuid::Uuid::new_v4().simple()),
        review_ticket_id: None,
        reviewer_task_id: reviewer_task.task_id.clone(),
        reviewed_task_id: reviewed_tid.map(ToOwned::to_owned),
        reviewed_delivery_version,
        reviewer_agent_key: reviewer_task.current_owner.clone(),
        verdict: canonical_verdict.to_string(),
        summary: summary.trim().to_string(),
        report_path: report,
        issued_at: now_rfc3339(),
        extra: BTreeMap::new(),
    };
    let journal_data = receipt_to_journal_map(&receipt);
    append_receipt_to_task(
        rt,
        &reviewer_task.task_id,
        Some(reviewer_task),
        &receipt,
        journal_data.clone(),
        true,
    );
    if let Some(target_tid) = reviewed_tid {
        if target_tid != reviewer_task.task_id && reviewed_snap.is_some() {
            append_receipt_to_task(rt, target_tid, None, &receipt, journal_data, false);
        }
    }
    Ok(receipt)
}

fn is_verifier_role(role: &str) -> bool {
    let lower = role.trim().to_ascii_lowercase();
    appsdk_table_engine::find_rule(mini_config::SWARM_ROLE_CLASS_TABLE, |(r, _)| *r == lower)
        .ok()
        .flatten()
        .is_some_and(|(_, cls)| *cls == mini_config::SwarmRoleClass::Verifier)
}

fn is_verifier_task(task: &TaskSnapshot, has_verdict: bool) -> bool {
    if has_verdict {
        return true;
    }
    let role_match = task
        .extra
        .get("subagentRole")
        .and_then(Value::as_str)
        .is_some_and(is_verifier_role);
    if role_match {
        return true;
    }
    is_verifier_role(short_role(&task.current_owner))
}

fn resolve_live_verifier(
    tasks: &BTreeMap<String, TaskSnapshot>,
    task: &TaskSnapshot,
) -> (Option<String>, Option<String>) {
    let sibling_verifier = tasks.values().find(|cand| {
        cand.task_id != task.task_id
            && !is_terminal_or_archived(cand)
            && cand
                .extra
                .get("verifyTargetTaskId")
                .and_then(Value::as_str)
                .map(str::trim)
                == Some(task.task_id.as_str())
    });
    if let Some(assigned) = task
        .extra
        .get("assignedVerifier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let assigned_tid = task
            .extra
            .get("assignedVerifierTaskId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let assigned_still_live = match assigned_tid {
            Some(vtid) => tasks.get(vtid).is_some_and(|vt| !is_terminal_or_archived(vt)),
            None => true,
        };
        if assigned_still_live {
            return (
                Some(assigned.to_string()),
                assigned_tid
                    .map(ToOwned::to_owned)
                    .or_else(|| sibling_verifier.map(|t| t.task_id.clone())),
            );
        }
    }
    if let Some(sib) = sibling_verifier {
        let owner = sib.current_owner.trim();
        let fallback_key = sib
            .extra
            .get("agentKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let verifier_key = if !owner.is_empty() {
            owner
        } else {
            fallback_key
        };
        if !verifier_key.is_empty() {
            return (Some(verifier_key.to_string()), Some(sib.task_id.clone()));
        }
    }
    (None, None)
}

/// Consume `lastTurnEndReview`, persist `ReviewReceipt` when applicable, run the 16-case
/// completion routing table, and return `true` when the worker must park in `ReadyForReview`.
pub fn settle_swarm_completion_and_receipt(
    rt: &MiniRuntime,
    latest: &TaskSnapshot,
    final_summary: &str,
) -> bool {
    let mut cur = latest.clone();
    let last_review = cur.extra.remove("lastTurnEndReview");
    let recorded_review = cur.extra.remove("lastRecordedReviewReceipt");
    if last_review.is_some() || recorded_review.is_some() {
        rt.store.update_task_in_memory(cur.clone());
    }

    let turn_verdict_raw = last_review
        .as_ref()
        .and_then(|v| non_empty_str(v, "reviewVerdict"));
    let rec_verdict_raw = recorded_review
        .as_ref()
        .and_then(|v| non_empty_str(v, "verdict"));
    let verdict_raw = turn_verdict_raw.or(rec_verdict_raw);
    let reviewed_task_id: Option<String> = last_review
        .as_ref()
        .and_then(|v| non_empty_str(v, "reviewedTaskId"))
        .or_else(|| {
            recorded_review
                .as_ref()
                .and_then(|v| non_empty_str(v, "reviewedTaskId"))
        })
        .or_else(|| {
            cur.extra
                .get("verifyTargetTaskId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToOwned::to_owned);
    let report_path = last_review
        .as_ref()
        .and_then(|v| non_empty_str(v, "reportPath"))
        .or_else(|| {
            recorded_review
                .as_ref()
                .and_then(|v| non_empty_str(v, "reportPath"))
        });
    let review_summary = last_review
        .as_ref()
        .and_then(|v| non_empty_str(v, "summary"))
        .or_else(|| {
            recorded_review
                .as_ref()
                .and_then(|v| non_empty_str(v, "summary"))
        })
        .unwrap_or(final_summary);

    let is_verifier = is_verifier_task(&cur, verdict_raw.is_some());
    let mut verdict_ok = true;
    if is_verifier {
        let already_recorded_same = rec_verdict_raw.is_some()
            && turn_verdict_raw
                .and_then(normalize_review_verdict)
                .map(|(v, _)| v)
                == rec_verdict_raw;
        if let Some(raw_v) = turn_verdict_raw.filter(|_| !already_recorded_same) {
            match record_review_receipt(
                rt,
                &cur,
                raw_v,
                reviewed_task_id.as_deref(),
                review_summary,
                report_path,
            ) {
                Ok(receipt) => {
                    verdict_ok = receipt.verdict != "rework";
                }
                Err(err) => {
                    log_warn("record_review_receipt", err);
                }
            }
            if let Some(refreshed) = rt.store.snapshot().tasks.get(&cur.task_id).cloned() {
                cur = refreshed;
            }
        } else if let Some(rec_v) = rec_verdict_raw {
            verdict_ok = normalize_review_verdict(rec_v).is_none_or(|(_, ok)| ok);
        }
    }

    let tasks_snap = rt.store.snapshot().tasks.clone();
    let (live_verifier, live_verifier_task_id) = resolve_live_verifier(&tasks_snap, &cur);
    let worker_target = reviewed_task_id
        .as_deref()
        .and_then(|tid| tasks_snap.get(tid))
        .map(|t| t.current_owner.trim().to_string())
        .filter(|owner| !owner.is_empty());

    let route_summary = if final_summary.trim().is_empty() {
        "turn completed"
    } else {
        final_summary
    };
    let receipt = match crate::board_ticket::route_swarm_completion(
        rt,
        &cur,
        is_verifier,
        live_verifier.as_deref(),
        worker_target.as_deref(),
        verdict_ok,
        route_summary,
    ) {
        Ok(r) => r,
        Err(err) => {
            log_warn("route_swarm_completion", err);
            return false;
        }
    };

    if receipt.action == "NotifyVerifierAndParkWorker" {
        if let Some(verifier_key) = live_verifier.as_deref() {
            let mut updated = rt
                .store
                .snapshot()
                .tasks
                .get(&cur.task_id)
                .cloned()
                .unwrap_or(cur.clone());
            updated
                .extra
                .insert("awaitingVerifier".to_string(), json!(verifier_key));
            rt.store.update_task_in_memory(updated);
        }
        if let Some(v_tid) = live_verifier_task_id {
            let needs_direct_wake = rt
                .store
                .snapshot()
                .tasks
                .get(&v_tid)
                .is_some_and(|t| is_wake_candidate(t, Some(&cur.task_id)) && t.status != mini_config::TaskStatus::Queued);
            if needs_direct_wake {
                let msg = format!(
                    "[verify-request] task={} owner={}: {}",
                    cur.task_id, cur.current_owner, route_summary
                );
                if let Err(err) = rt.send_task_message_inner(
                    &v_tid,
                    &msg,
                    true,
                    Some(&cur.current_owner),
                    false,
                ) {
                    log_warn(&format!("wake verifier task {v_tid}"), err);
                }
            }
        }
        return true;
    }

    if receipt.action == "NotifyWorkerRework" {
        if let Some(worker_tid) = reviewed_task_id.as_deref() {
            let needs_direct_wake = rt
                .store
                .snapshot()
                .tasks
                .get(worker_tid)
                .is_some_and(|t| is_wake_candidate(t, Some(&cur.task_id)) && t.status != mini_config::TaskStatus::Queued);
            if needs_direct_wake {
                let rework_msg = format!(
                    "[review-rework] from @{} task={}: {}",
                    cur.current_owner, cur.task_id, route_summary
                );
                if let Err(err) = rt.send_task_message_inner(
                    worker_tid,
                    &rework_msg,
                    true,
                    Some(&cur.current_owner),
                    false,
                ) {
                    log_warn(&format!("wake worker rework {worker_tid}"), err);
                }
            }
        }
    }

    false
}
