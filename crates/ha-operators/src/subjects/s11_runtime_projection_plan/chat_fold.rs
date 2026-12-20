use super::*;

// ---------------------------------------------------------------------------
// 2. Chat Journal Fold, Timeline Cutoff & Task Conclusion Dedupe Circuit
// ---------------------------------------------------------------------------

pub struct ChatJournalFoldPlanContext<'a> {
    pub raw_entries: &'a [JournalEntry],
    pub policy: &'a ChatFoldAndRollbackPolicyTable,
}

/// Compact hot request (`24` bytes `<= 64` bytes) for `s11_chat_journal_fold_and_dedupe_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatJournalFoldPlanRequest {
    pub before_seq_cutoff: Option<u64>,
    pub apply_tail_window: bool,
}

struct ScannedChatBoundaries {
    latest_rollback_seq: u64,
    session_boundary_ts: Option<String>,
    timeline_cutoff_ts: Option<String>,
    before_seq_cutoff: Option<u64>,
    apply_tail_window: bool,
}

pub fn fold_effective_chat_entries(entries: Vec<JournalEntry>) -> Vec<JournalEntry> {
    let mut effective = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry.kind.as_str() {
            "chat.rollback" => {
                if let Some(before_seq) = entry.data.get("beforeSeq").and_then(Value::as_u64) {
                    effective.retain(|e: &JournalEntry| e.seq < before_seq);
                }
            }
            "chat.clear" => {
                effective.clear();
            }
            "chat.session_new" | "chat.compact" => {
                effective.clear();
                effective.push(entry);
            }
            _ => {
                effective.push(entry);
            }
        }
    }
    effective
}

fn scan_chat_boundaries_and_rollbacks(
    ctx: &ChatJournalFoldPlanContext<'_>,
    req: ChatJournalFoldPlanRequest,
) -> Result<ScannedChatBoundaries, String> {
    let mut latest_rollback_seq: u64 = 0;
    let mut session_boundary_ts: Option<String> = None;
    let mut timeline_cutoff_ts: Option<String> = None;
    for e in ctx.raw_entries {
        match e.kind.as_str() {
            "chat.clear" | "chat.session_new" => {
                latest_rollback_seq = e.seq;
                session_boundary_ts = Some(e.ts.clone());
                timeline_cutoff_ts = Some(e.ts.clone());
            }
            "chat.compact" => {
                latest_rollback_seq = e.seq;
                timeline_cutoff_ts = Some(e.ts.clone());
            }
            "chat.rollback" => {
                latest_rollback_seq = e.seq;
            }
            _ => {}
        }
    }
    Ok(ScannedChatBoundaries {
        latest_rollback_seq,
        session_boundary_ts,
        timeline_cutoff_ts,
        before_seq_cutoff: req.before_seq_cutoff,
        apply_tail_window: req.apply_tail_window,
    })
}

fn fold_effective_window_and_fingerprint(
    ctx: &ChatJournalFoldPlanContext<'_>,
    mid: ScannedChatBoundaries,
) -> Result<FoldedChatSnapshot, String> {
    let mut effective = fold_effective_chat_entries(ctx.raw_entries.to_vec());
    if let Some(before_seq) = mid.before_seq_cutoff {
        effective.retain(|e| e.seq < before_seq);
    }
    let total_effective_len = effective.len();
    let cap = ctx.policy.folded_tail_window;
    if mid.apply_tail_window && cap > 0 && effective.len() > cap {
        let drain_end = effective.len() - cap;
        effective.drain(..drain_end);
    }
    let first_seq = effective.first().map(|e| e.seq).unwrap_or(0);
    let latest_seq = effective.last().map(|e| e.seq).unwrap_or(0);
    let mut hasher = DefaultHasher::new();
    effective.len().hash(&mut hasher);
    first_seq.hash(&mut hasher);
    latest_seq.hash(&mut hasher);
    mid.latest_rollback_seq.hash(&mut hasher);
    mid.timeline_cutoff_ts.hash(&mut hasher);
    for m in &effective {
        m.seq.hash(&mut hasher);
        m.ts.hash(&mut hasher);
    }
    Ok(FoldedChatSnapshot {
        tail_entries: effective,
        total_effective_len,
        first_seq,
        latest_seq,
        latest_rollback_seq: mid.latest_rollback_seq,
        session_boundary_ts: mid.session_boundary_ts,
        timeline_cutoff_ts: mid.timeline_cutoff_ts,
        entries_fingerprint_hash: hasher.finish(),
    })
}

/// Compile-time wired S11 chat journal boundary, rollback & window fingerprint folding chip.
#[compile_chips(typed)]
pub fn s11_chat_journal_fold_and_dedupe_plan<'a>() -> impl CompositeChip<ChatJournalFoldPlanContext<'a>, ChatJournalFoldPlanRequest, FoldedChatSnapshot, > {
    StaticChain::bind_chips(
        "S11ChatJournalFoldAndDedupePlan",
        "chat_journal_fold_plan_request",
        "folded_chat_snapshot",
        [
            Chip::new(
                "ScanChatBoundariesAndRollbacks",
                "chat_journal_fold_plan_request",
                "scanned_chat_boundaries",
                Effect::Pure,
                scan_chat_boundaries_and_rollbacks,
            ),
            Chip::new(
                "FoldEffectiveWindowAndFingerprint",
                "scanned_chat_boundaries",
                "folded_chat_snapshot",
                Effect::Pure,
                fold_effective_window_and_fingerprint,
            ),
        ],
    )
}

pub fn strip_zero_width_and_trim(content: &str) -> String {
    content
        .replace(
            ['\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}'],
            "",
        )
        .trim()
        .to_string()
}

pub fn build_chat_message_record(
    role: &str,
    content: &str,
    task_id: Option<&str>,
    images: &[ImageAttachment],
    delivery_event_id: Option<&str>,
    provider_id: Option<&str>,
) -> Option<BTreeMap<String, Value>> {
    let cleaned = strip_zero_width_and_trim(content);
    if role == "assistant" && images.is_empty() && cleaned.is_empty() {
        return None;
    }
    let persisted_content = if role == "assistant" {
        cleaned.as_str()
    } else {
        content
    };
    let mut m = BTreeMap::new();
    m.insert("role".into(), Value::String(role.to_string()));
    m.insert(
        "content".into(),
        Value::String(persisted_content.to_string()),
    );
    if let Some(tid) = task_id {
        m.insert("taskId".into(), Value::String(tid.to_string()));
    }
    if let Some(eid) = delivery_event_id.map(str::trim).filter(|s| !s.is_empty()) {
        m.insert("deliveryEventId".into(), Value::String(eid.to_string()));
    }
    if role == "user" {
        if let Some(pid) = provider_id.map(str::trim).filter(|s| !s.is_empty()) {
            m.insert("providerId".into(), Value::String(pid.to_string()));
        }
    }
    if !images.is_empty() {
        if let Ok(v) = serde_json::to_value(images) {
            m.insert("images".into(), v);
        }
    }
    Some(m)
}

pub fn plan_task_conclusion_chat_append(
    content: &str,
    agent_key: &str,
    task_id: &str,
    meta: Option<&TaskConclusionMeta>,
    history: &[JournalEntry],
) -> Option<(BTreeMap<String, Value>, Value)> {
    let trimmed = content.trim();
    if trimmed.is_empty() || agent_key.trim().is_empty() {
        return None;
    }
    let incoming_checkpoint_id = meta
        .and_then(|x| x.checkpoint_id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let incoming_owner_epoch = meta.and_then(|x| x.owner_epoch).filter(|&ep| ep > 0);
    let mut dedupe_facts = TaskConclusionChatDedupeFacts {
        same_checkpoint_id: false,
        same_owner_epoch: false,
        same_trimmed_body: false,
        has_distinct_checkpoint_ids: false,
        legacy_both_unversioned_same_task_conclusion: false,
    };
    let mut all_same_epoch_conclusions_have_ckpt = true;
    for e in history
        .iter()
        .rev()
        .take_while(|e| e.data.get("role").and_then(Value::as_str) != Some("user"))
    {
        if e.data.get("taskId").and_then(Value::as_str) != Some(task_id) {
            continue;
        }
        let existing_is_conclusion = e
            .data
            .get("isTaskConclusion")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let existing_checkpoint_id = e
            .data
            .get("conclusionCheckpointId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let existing_owner_epoch = e
            .data
            .get("conclusionOwnerEpoch")
            .and_then(Value::as_u64)
            .filter(|&ep| ep > 0);
        if let (Some(a), Some(b)) = (existing_checkpoint_id, incoming_checkpoint_id) {
            if a == b {
                dedupe_facts.same_checkpoint_id = true;
            }
        }
        if existing_is_conclusion {
            if let (Some(a), Some(b)) = (existing_owner_epoch, incoming_owner_epoch) {
                if a == b {
                    dedupe_facts.same_owner_epoch = true;
                    if existing_checkpoint_id.is_none() {
                        all_same_epoch_conclusions_have_ckpt = false;
                    }
                }
            }
        }
        if e.data.get("role").and_then(Value::as_str) == Some("assistant")
            && e.data
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|c| c.trim() == trimmed)
        {
            dedupe_facts.same_trimmed_body = true;
        }
        if existing_is_conclusion
            && existing_checkpoint_id.is_none()
            && existing_owner_epoch.is_none()
            && incoming_checkpoint_id.is_none()
            && incoming_owner_epoch.is_none()
        {
            dedupe_facts.legacy_both_unversioned_same_task_conclusion = true;
        }
    }
    dedupe_facts.has_distinct_checkpoint_ids = incoming_checkpoint_id.is_some()
        && !dedupe_facts.same_checkpoint_id
        && (!dedupe_facts.same_owner_epoch || all_same_epoch_conclusions_have_ckpt);
    if evaluate_task_conclusion_chat_dedupe(dedupe_facts)
        == TaskConclusionChatDedupeAction::SkipDuplicate
    {
        return None;
    }

    let mut m = BTreeMap::new();
    m.insert("role".into(), Value::String("assistant".to_string()));
    m.insert("content".into(), Value::String(trimmed.to_string()));
    m.insert("taskId".into(), Value::String(task_id.to_string()));
    m.insert("isTaskConclusion".into(), Value::Bool(true));
    if let Some(ckpt_id) = incoming_checkpoint_id {
        m.insert(
            "conclusionCheckpointId".into(),
            Value::String(ckpt_id.to_string()),
        );
    }
    if let Some(epoch) = incoming_owner_epoch {
        m.insert("conclusionOwnerEpoch".into(), Value::from(epoch));
    }
    let task_outcome = meta
        .map(|x| x.task_outcome.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("succeeded");
    if let Some(meta) = meta {
        if !meta.task_title.trim().is_empty() {
            m.insert(
                "taskTitle".into(),
                Value::String(meta.task_title.trim().to_string()),
            );
        }
        if !meta.task_outcome.trim().is_empty() {
            m.insert(
                "taskOutcome".into(),
                Value::String(meta.task_outcome.trim().to_string()),
            );
        }
        if let Some(deliv) = meta
            .delivery_outcome
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("deliveryOutcome".into(), Value::String(deliv.to_string()));
        }
        if let Some(sum) = meta
            .conclusion_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            m.insert("conclusionSummary".into(), Value::String(sum.to_string()));
        }
        if !meta.delegated_steps.is_empty() {
            m.insert(
                "delegatedSteps".into(),
                Value::Array(meta.delegated_steps.clone()),
            );
        }
    }
    let broadcast = json!({
        "role": "assistant",
        "agentKey": agent_key,
        "taskId": task_id,
        "isTaskConclusion": true,
        "taskOutcome": task_outcome,
    });
    Some((m, broadcast))
}

pub fn should_retain_task_after_timeline_cutoff(snap: &TaskSnapshot, cutoff_ts: &str) -> bool {
    let is_active = !matches!(
        classify_board_lane(snap),
        BoardLane::Completed | BoardLane::Archived
    );
    if is_active {
        return true;
    }
    if let (Some(c_dt), Some(t_dt)) = (
        parse_utc_rfc3339(cutoff_ts),
        parse_utc_rfc3339(&snap.created_at),
    ) {
        t_dt > c_dt
    } else {
        snap.created_at.as_str() > cutoff_ts
    }
}

