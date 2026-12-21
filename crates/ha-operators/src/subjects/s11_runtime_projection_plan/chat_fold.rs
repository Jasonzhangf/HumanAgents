// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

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
        let kind = entry.kind.as_str();
        let is_rollback = cmp::eq(kind, "chat.rollback");
        let is_clear = cmp::eq(kind, "chat.clear");
        let is_boundary = logic::or(
            cmp::eq(kind, "chat.session_new"),
            cmp::eq(kind, "chat.compact"),
        );
        is_rollback
            .then(|| {
                entry
                    .data
                    .get("beforeSeq")
                    .and_then(Value::as_u64)
            })
            .flatten()
            .map(|before_seq| {
                effective.retain(|e: &JournalEntry| e.seq < before_seq);
            });
        is_clear.then(|| effective.clear());
        is_boundary.then(|| {
            effective.clear();
            effective.push(entry.clone());
        });
        logic::not(logic::or3(is_rollback, is_clear, is_boundary))
            .then(|| effective.push(entry));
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
        let kind = e.kind.as_str();
        let is_session_reset = logic::or(
            cmp::eq(kind, "chat.clear"),
            cmp::eq(kind, "chat.session_new"),
        );
        let is_compact = cmp::eq(kind, "chat.compact");
        let is_rollback = cmp::eq(kind, "chat.rollback");
        latest_rollback_seq = mux::mux2_owned(
            logic::or3(is_session_reset, is_compact, is_rollback),
            e.seq,
            latest_rollback_seq,
        );
        let cutoff_ts = logic::or(is_session_reset, is_compact).then(|| e.ts.clone());
        timeline_cutoff_ts = cutoff_ts.or(timeline_cutoff_ts);
        session_boundary_ts = is_session_reset
            .then(|| e.ts.clone())
            .or(session_boundary_ts);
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
    mid.before_seq_cutoff.map(|before_seq| {
        effective.retain(|e| e.seq < before_seq);
    });
    let total_effective_len = effective.len();
    let cap = ctx.policy.folded_tail_window;
    logic::and3(mid.apply_tail_window, cap > 0, effective.len() > cap).then(|| {
        let drain_end = effective.len() - cap;
        effective.drain(..drain_end);
    });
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
    let skip_empty_assistant = logic::and3(
        cmp::eq(role, "assistant"),
        images.is_empty(),
        cleaned.is_empty(),
    );
    mux::mux2_lazy(
        skip_empty_assistant,
        (),
        |_| None,
        |_| {
            let persisted_content =
                mux::mux2_owned(cmp::eq(role, "assistant"), cleaned.as_str(), content);
            let mut m = BTreeMap::new();
            m.insert("role".into(), Value::String(role.to_string()));
            m.insert(
                "content".into(),
                Value::String(persisted_content.to_string()),
            );
            task_id.map(|tid| {
                m.insert("taskId".into(), Value::String(tid.to_string()));
            });
            delivery_event_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|eid| {
                    m.insert("deliveryEventId".into(), Value::String(eid.to_string()));
                });
            logic::and(cmp::eq(role, "user"), provider_id.is_some())
                .then(|| provider_id.map(str::trim).filter(|s| !s.is_empty()))
                .flatten()
                .map(|pid| {
                    m.insert("providerId".into(), Value::String(pid.to_string()));
                });
            logic::not(images.is_empty())
                .then(|| serde_json::to_value(images).ok())
                .flatten()
                .map(|v| {
                    m.insert("images".into(), v);
                });
            Some(m)
        },
    )
}

fn build_task_conclusion_chat_append(
    trimmed: &str,
    agent_key: &str,
    task_id: &str,
    meta: Option<&TaskConclusionMeta>,
    history: &[JournalEntry],
) -> Option<(BTreeMap<String, Value>, Value)> {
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
        .filter(|e| e.data.get("taskId").and_then(Value::as_str) == Some(task_id))
    {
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
        dedupe_facts.same_checkpoint_id |= logic::and(
            existing_checkpoint_id.is_some(),
            incoming_checkpoint_id.is_some(),
        ) && existing_checkpoint_id == incoming_checkpoint_id;
        let same_epoch = logic::and(
            existing_is_conclusion,
            logic::and(
                existing_owner_epoch.is_some(),
                incoming_owner_epoch.is_some(),
            ),
        ) && existing_owner_epoch == incoming_owner_epoch;
        dedupe_facts.same_owner_epoch |= same_epoch;
        all_same_epoch_conclusions_have_ckpt &=
            logic::not(logic::and(same_epoch, existing_checkpoint_id.is_none()));
        dedupe_facts.same_trimmed_body |= logic::and(
            cmp::eq(
                e.data.get("role").and_then(Value::as_str),
                Some("assistant"),
            ),
            e.data
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|c| c.trim() == trimmed),
        );
        dedupe_facts.legacy_both_unversioned_same_task_conclusion |= logic::and4(
            existing_is_conclusion,
            existing_checkpoint_id.is_none(),
            existing_owner_epoch.is_none(),
            logic::and(
                incoming_checkpoint_id.is_none(),
                incoming_owner_epoch.is_none(),
            ),
        );
    }
    dedupe_facts.has_distinct_checkpoint_ids = incoming_checkpoint_id.is_some()
        && !dedupe_facts.same_checkpoint_id
        && (!dedupe_facts.same_owner_epoch || all_same_epoch_conclusions_have_ckpt);
    let skip_duplicate = cmp::eq(
        evaluate_task_conclusion_chat_dedupe(dedupe_facts),
        TaskConclusionChatDedupeAction::SkipDuplicate,
    );
    mux::mux2_lazy(
        skip_duplicate,
        (),
        |_| None,
        |_| {
            let mut m = BTreeMap::new();
            m.insert("role".into(), Value::String("assistant".to_string()));
            m.insert("content".into(), Value::String(trimmed.to_string()));
            m.insert("taskId".into(), Value::String(task_id.to_string()));
            m.insert("isTaskConclusion".into(), Value::Bool(true));
            incoming_checkpoint_id.map(|ckpt_id| {
                m.insert(
                    "conclusionCheckpointId".into(),
                    Value::String(ckpt_id.to_string()),
                );
            });
            incoming_owner_epoch.map(|epoch| {
                m.insert("conclusionOwnerEpoch".into(), Value::from(epoch));
            });
            let task_outcome = meta
                .map(|x| x.task_outcome.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("succeeded");
            meta.map(|meta| {
                logic::not(meta.task_title.trim().is_empty()).then(|| {
                    m.insert(
                        "taskTitle".into(),
                        Value::String(meta.task_title.trim().to_string()),
                    );
                });
                logic::not(meta.task_outcome.trim().is_empty()).then(|| {
                    m.insert(
                        "taskOutcome".into(),
                        Value::String(meta.task_outcome.trim().to_string()),
                    );
                });
                meta.delivery_outcome
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|deliv| {
                        m.insert("deliveryOutcome".into(), Value::String(deliv.to_string()));
                    });
                meta.conclusion_summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|sum| {
                        m.insert("conclusionSummary".into(), Value::String(sum.to_string()));
                    });
                logic::not(meta.delegated_steps.is_empty()).then(|| {
                    m.insert(
                        "delegatedSteps".into(),
                        Value::Array(meta.delegated_steps.clone()),
                    );
                });
            });
            let broadcast = json!({
                "role": "assistant",
                "agentKey": agent_key,
                "taskId": task_id,
                "isTaskConclusion": true,
                "taskOutcome": task_outcome,
            });
            Some((m, broadcast))
        },
    )
}

pub fn plan_task_conclusion_chat_append(
    content: &str,
    agent_key: &str,
    task_id: &str,
    meta: Option<&TaskConclusionMeta>,
    history: &[JournalEntry],
) -> Option<(BTreeMap<String, Value>, Value)> {
    let trimmed = content.trim();
    let skip_empty = logic::or(trimmed.is_empty(), agent_key.trim().is_empty());
    mux::mux2_lazy(
        skip_empty,
        (),
        |_| None,
        |_| build_task_conclusion_chat_append(trimmed, agent_key, task_id, meta, history),
    )
}

pub fn should_retain_task_after_timeline_cutoff(snap: &TaskSnapshot, cutoff_ts: &str) -> bool {
    let is_active = logic::not(logic::or(
        cmp::eq(classify_board_lane(snap), BoardLane::Completed),
        cmp::eq(classify_board_lane(snap), BoardLane::Archived),
    ));
    mux::mux2_lazy(
        is_active,
        (),
        |_| true,
        |_| {
            parse_utc_rfc3339(cutoff_ts)
                .zip(parse_utc_rfc3339(&snap.created_at))
                .map(|(c_dt, t_dt)| t_dt > c_dt)
                .unwrap_or_else(|| snap.created_at.as_str() > cutoff_ts)
        },
    )
}

