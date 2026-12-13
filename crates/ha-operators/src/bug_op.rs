use ha_types::{BugKind, BugRecord, BugStatus, JournalEntry};
use serde_json::Value;
use std::collections::HashMap;

pub fn project_bug_slug(project_id: &str) -> String {
    if project_id.trim().is_empty() || ha_types::is_global_project(project_id) {
        return "global".to_string();
    }
    let cleaned: String = project_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(18)
        .collect();
    if cleaned.is_empty() {
        "proj".to_string()
    } else {
        cleaned
    }
}

pub fn next_bug_id(existing: &[BugRecord], project_id: &str, kind: &BugKind) -> String {
    let prefix_kind = match kind {
        BugKind::Bug => "BUG",
        BugKind::Feature => "FEAT",
    };
    let slug = project_bug_slug(project_id);
    let prefix = format!("{prefix_kind}-{slug}-");
    let mut max_seq: usize = 0;
    for b in existing {
        if let Some(rest) = b.bug_id.strip_prefix(&prefix) {
            if let Ok(n) = rest.parse::<usize>() {
                if n > max_seq {
                    max_seq = n;
                }
            }
        }
    }
    format!("{prefix}{:04}", max_seq + 1)
}

pub fn normalize_bug_severity(severity: Option<&str>, title: &str) -> String {
    if let Some(raw) = severity.map(str::trim).filter(|s| !s.is_empty()) {
        let low = raw.to_ascii_lowercase();
        if matches!(low.as_str(), "p0" | "p1" | "p2" | "p3") {
            return low;
        }
    }
    let upper = title.to_ascii_uppercase();
    for (needle, norm) in [("[P0]", "p0"), ("[P1]", "p1"), ("[P2]", "p2"), ("[P3]", "p3")] {
        if upper.contains(needle) {
            return norm.to_string();
        }
    }
    "p2".to_string()
}

pub fn bug_severity_rank(severity: Option<&str>, title: &str) -> u8 {
    match normalize_bug_severity(severity, title).as_str() {
        "p0" => 0,
        "p1" => 1,
        "p2" => 2,
        "p3" => 3,
        _ => 4,
    }
}

pub fn fold_bug_journal(
    entries: Vec<JournalEntry>,
    project_id: Option<&str>,
    kind: Option<BugKind>,
    include_closed: bool,
) -> Vec<BugRecord> {
    let mut by_id: HashMap<String, BugRecord> = HashMap::new();
    for e in entries {
        let d = &e.data;
        let str_f = |k: &str| d.get(k).and_then(|v| v.as_str()).map(ToString::to_string);
        match e.kind.as_str() {
            "bug.created" => {
                let obj = Value::Object(d.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
                if let Ok(rec) = serde_json::from_value::<BugRecord>(obj) {
                    by_id.insert(rec.bug_id.clone(), rec);
                }
            }
            "bug.reopened" => {
                if let Some(bid) = str_f("bugId") {
                    if let Some(rec) = by_id.get_mut(&bid) {
                        // State-machine law: consult the canonical BugFSM transition table
                        // (Resolved, Closed, or Unknown can transition into Reopened and
                        // increment `reopen_count`). Duplicate `bug.reopened` events on an
                        // already-active bug append evidence without inflating count.
                        let can_reopen = crate::fsm::is_bug_op_enabled(
                            rec.status,
                            crate::fsm::BugOp::Reopen,
                        );
                        let plan = if can_reopen {
                            match crate::fsm::evaluate_bug_transition(
                                rec,
                                BugStatus::Reopened,
                                false,
                            ) {
                                Ok(plan) => Some(plan),
                                Err(error) => {
                                    eprintln!("cannot fold persisted bug.reopened event: {error}");
                                    None
                                }
                            }
                        } else {
                            None
                        };
                        if let Some(plan) = &plan {
                            *rec = ha_types::BugRecord {
                                status: plan.next_status,
                                ..rec.clone()
                            };
                            if plan.increment_reopen_count {
                                rec.reopen_count = rec.reopen_count.saturating_add(1);
                                rec.reopened_at = Some(e.ts.clone());
                                rec.discarded = false;
                            }
                            if plan.clear_resolution {
                                rec.resolution = None;
                            }
                        }
                        if let Some(reason) = str_f("reason").filter(|s| !s.trim().is_empty()) {
                            let tag = if plan.is_some_and(|plan| plan.increment_reopen_count) {
                                format!("[Reopen #{}] {}", rec.reopen_count, reason.trim())
                            } else {
                                reason.trim().to_string()
                            };
                            rec.evidence.push(tag);
                        }
                        if let Some(ev) = str_f("evidence").filter(|s| !s.trim().is_empty()) {
                            rec.evidence.push(ev.trim().to_string());
                        }
                        rec.updated_at = e.ts;
                    }
                }
            }
            "bug.updated" => {
                if let Some(bid) = str_f("bugId") {
                    if let Some(rec) = by_id.get_mut(&bid) {
                        let new_status = d
                            .get("status")
                            .and_then(|v| serde_json::from_value::<BugStatus>(v.clone()).ok());
                        if let Some(st) = new_status {
                            // Journal replay folds accepted historical facts. Do not re-run
                            // today's admission rules or reinterpret a persisted `open` as
                            // an explicit reopen operation.
                            let was_reopened = rec.status.is_closed_like() && st == BugStatus::Reopened;
                            rec.status = st;
                            if matches!(st, BugStatus::Open | BugStatus::Reopened) {
                                rec.resolution = None;
                            }
                            if was_reopened {
                                rec.reopen_count = rec.reopen_count.saturating_add(1);
                                rec.reopened_at = Some(e.ts.clone());
                                rec.discarded = false;
                            }
                        }
                        if let Some(discarded) = d.get("discarded").and_then(Value::as_bool) {
                            rec.discarded = discarded;
                        }
                        if let Some(title) = str_f("title").filter(|s| !s.trim().is_empty()) {
                            rec.title = title.trim().to_string();
                        }
                        if let Some(desc) = str_f("description").filter(|s| !s.trim().is_empty()) {
                            rec.description = desc.trim().to_string();
                        }
                        if let Some(res) = str_f("resolution").filter(|s| !s.trim().is_empty()) {
                            rec.resolution = Some(res.trim().to_string());
                        }
                        if let Some(note) = str_f("note").filter(|s| !s.trim().is_empty()) {
                            rec.evidence.push(note.trim().to_string());
                        }
                        if let Some(ev) = str_f("evidence").filter(|s| !s.trim().is_empty()) {
                            rec.evidence.push(ev.trim().to_string());
                        }
                        if let Some(tid) = str_f("linkedTicketId").filter(|s| !s.trim().is_empty()) {
                            if !rec.linked_ticket_ids.iter().any(|x| x == tid.trim()) {
                                rec.linked_ticket_ids.push(tid.trim().to_string());
                            }
                        }
                        rec.updated_at = e.ts;
                    }
                }
            }
            _ => {}
        }
    }
    let mut out: Vec<BugRecord> = by_id
        .into_values()
        .filter(|b| project_id.map(|p| b.project_id == p).unwrap_or(true))
        .filter(|b| kind.as_ref().map(|k| &b.kind == k).unwrap_or(true))
        .filter(|b| include_closed || !b.status.is_closed_like())
        .collect();
    out.sort_by(|a, b| {
        bug_severity_rank(a.severity.as_deref(), &a.title)
            .cmp(&bug_severity_rank(b.severity.as_deref(), &b.title))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    out
}

pub fn search_bugs_scored(all: Vec<BugRecord>, query: &str) -> Vec<BugRecord> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return all;
    }
    let tokens: Vec<&str> = q
        .split(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | '/' | ':' | '|' | '，' | '。' | '、')
        })
        .filter(|s| s.chars().count() >= 2)
        .collect();

    let mut scored: Vec<(usize, BugRecord)> = Vec::new();
    for b in all {
        let haystack = format!(
            "{} {} {} {} {}",
            b.bug_id.to_lowercase(),
            b.title.to_lowercase(),
            b.description.to_lowercase(),
            b.tags.join(" ").to_lowercase(),
            b.evidence.join(" ").to_lowercase(),
        );
        let mut score = 0usize;
        if b.bug_id.to_lowercase() == q {
            score += 100;
        } else if b.title.to_lowercase().contains(&q) {
            score += 40;
        } else if haystack.contains(&q) {
            score += 20;
        }
        for tok in &tokens {
            if b.title.to_lowercase().contains(tok) {
                score += 8;
            } else if haystack.contains(tok) {
                score += 3;
            }
        }
        if score > 0 {
            scored.push((score, b));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.updated_at.cmp(&a.1.updated_at)));
    scored.into_iter().map(|(_, b)| b).collect()
}

pub fn format_bugs_context(bugs: &[BugRecord]) -> String {
    let mut sections = Vec::new();
    for b in bugs {
        let kind_label = match b.kind {
            BugKind::Bug => "Bug",
            BugKind::Feature => "Feature",
        };
        let mut lines = vec![format!(
            "- [{} | {} | {:?}{}] {}",
            b.bug_id,
            kind_label,
            b.status,
            if b.reopen_count > 0 {
                format!(" | 重开 {} 次", b.reopen_count)
            } else {
                String::new()
            },
            b.title
        )];
        if !b.description.trim().is_empty() && b.description.trim() != b.title.trim() {
            lines.push(format!("  描述：{}", b.description.trim()));
        }
        if let Some(res) = b.resolution.as_deref().filter(|s| !s.trim().is_empty()) {
            lines.push(format!("  上次结案记录：{}", res.trim()));
        }
        if !b.evidence.is_empty() {
            let tail: Vec<String> = b.evidence.iter().rev().take(3).rev().cloned().collect();
            lines.push(format!("  最近证据/记录：{}", tail.join(" ; ")));
        }
        sections.push(lines.join("\n"));
    }
    if sections.is_empty() {
        String::new()
    } else {
        format!("\n\n[关联 Bug/Feature 真源]\n{}", sections.join("\n"))
    }
}
