use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use std::sync::Arc;
// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 3. Session Rollback & Rerun Target Adjudication Circuit
// ---------------------------------------------------------------------------

pub struct SessionRollbackPlanContext<'a> {
    pub effective_entries: &'a [JournalEntry],
    pub prevalidated_target: Option<&'a JournalEntry>,
    pub explicit_input: Option<&'a str>,
    pub explicit_provider_id: Option<&'a str>,
    pub explicit_images: &'a [ImageAttachment],
    pub all_tasks: &'a HashMap<String, Arc<TaskSnapshot>>,
    pub owned_tasks: &'a [(String, String, bool)],
}

/// Compact hot request (`16` bytes `<= 64` bytes) for `s11_session_rollback_and_rerun_plan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRollbackPlanRequest {
    pub seq: u64,
    pub require_user_role: bool,
}

struct ValidatedRollbackTarget {
    seq: u64,
    target_entry: JournalEntry,
    trimmed_input: Option<String>,
    inherited_provider: Option<String>,
    inherited_images: Vec<ImageAttachment>,
}

#[derive(Debug, Clone)]
pub struct SessionRollbackExecutionPlan {
    pub seq: u64,
    pub target_entry: JournalEntry,
    pub cutoff_ts: String,
    pub target_content: String,
    pub kept_count: usize,
    pub removed_task_ids: HashSet<String>,
    pub initial_archive_task_ids: Vec<String>,
    pub shared_main_rewind_task_ids: Vec<String>,
    pub trimmed_rerun_input: Option<String>,
    pub inherited_provider: Option<String>,
    pub inherited_images: Vec<ImageAttachment>,
}

pub fn ts_is_at_or_after_cutoff(ts: &str, cutoff_ts: &str) -> bool {
    parse_utc_rfc3339(cutoff_ts)
        .zip(parse_utc_rfc3339(ts))
        .map(|(c_dt, e_dt)| e_dt >= c_dt)
        .unwrap_or_else(|| ts >= cutoff_ts)
}

fn validate_rollback_target_and_inheritance(
    ctx: &SessionRollbackPlanContext<'_>,
    req: SessionRollbackPlanRequest,
) -> Result<ValidatedRollbackTarget, String> {
    let Some(()) = (req.seq > 0).then_some(()) else {
        return Err("seq 必须大于 0".into());
    };
    let raw_trimmed = ctx.explicit_input.map(str::trim);
    let Some(()) = logic::not(raw_trimmed.is_some_and(|t| t.is_empty())).then_some(()) else {
        return Err("重跑输入不能为空".into());
    };
    let trimmed_input = raw_trimmed.map(ToString::to_string);
    let target_entry = ctx
        .prevalidated_target
        .cloned()
        .or_else(|| {
            ctx.effective_entries
                .iter()
                .find(|e| e.seq == req.seq)
                .cloned()
        })
        .ok_or_else(|| format!("未找到消息 #{}", req.seq))?;
    let non_user_forbidden = logic::and(
        req.require_user_role,
        cmp::ne(
            target_entry.data.get("role").and_then(Value::as_str),
            Some("user"),
        ),
    );
    let Some(()) = logic::not(non_user_forbidden).then_some(()) else {
        return Err(format!("消息 #{} 不是用户消息，无法重跑", req.seq));
    };

    let explicit_provider = ctx
        .explicit_provider_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let entry_provider = target_entry
        .data
        .get("providerId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let linked_task_provider = target_entry
        .data
        .get("taskId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|tid| {
            ctx.all_tasks
                .get(tid)
                .and_then(|t| t.provider_id.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        });
    let inherited_provider = explicit_provider
        .or(entry_provider)
        .or(linked_task_provider);
    let inherited_images = mux::mux2_owned(
        !ctx.explicit_images.is_empty(),
        ctx.explicit_images.to_vec(),
        target_entry
            .data
            .get("images")
            .and_then(|v| serde_json::from_value::<Vec<ImageAttachment>>(v.clone()).ok())
            .unwrap_or_default(),
    );

    Ok(ValidatedRollbackTarget {
        seq: req.seq,
        target_entry,
        trimmed_input,
        inherited_provider,
        inherited_images,
    })
}

fn classify_rollback_archive_and_rewind_targets(
    ctx: &SessionRollbackPlanContext<'_>,
    mid: ValidatedRollbackTarget,
) -> Result<SessionRollbackExecutionPlan, String> {
    let cutoff_ts = mid.target_entry.ts.clone();
    let target_content = mid
        .target_entry
        .data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let kept_count = ctx
        .effective_entries
        .iter()
        .filter(|e| e.seq < mid.seq)
        .count();
    let removed_task_ids: HashSet<String> = ctx
        .effective_entries
        .iter()
        .filter(|e| e.seq >= mid.seq)
        .filter_map(|e| e.data.get("taskId").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();

    let mut initial_archive_task_ids = Vec::new();
    let mut shared_main_rewind_task_ids = Vec::new();
    for (tid, created_at, is_shared_main) in ctx.owned_tasks {
        let archive = logic::or(
            ts_is_at_or_after_cutoff(created_at, &cutoff_ts),
            logic::and(logic::not(*is_shared_main), removed_task_ids.contains(tid)),
        );
        archive
            .then(|| initial_archive_task_ids.push(tid.clone()))
            .unwrap_or(());
        logic::and(logic::not(archive), *is_shared_main)
            .then(|| shared_main_rewind_task_ids.push(tid.clone()))
            .unwrap_or(());
    }

    Ok(SessionRollbackExecutionPlan {
        seq: mid.seq,
        target_entry: mid.target_entry,
        cutoff_ts,
        target_content,
        kept_count,
        removed_task_ids,
        initial_archive_task_ids,
        shared_main_rewind_task_ids,
        trimmed_rerun_input: mid.trimmed_input,
        inherited_provider: mid.inherited_provider,
        inherited_images: mid.inherited_images,
    })
}

pub const CHIP_CHAIN_S11_SESSION_ROLLBACK_AND_RERUN_PLAN: ChipChainSpec<2> = ChipChainSpec::new(
    "S11SessionRollbackAndRerunPlan",
    "session_rollback_plan_request",
    "session_rollback_execution_plan",
    [
        ChipStepSpec::new("ValidateRollbackTargetAndInheritance", "session_rollback_plan_request", "validated_rollback_target", Effect::Pure),
        ChipStepSpec::new("ClassifyRollbackArchiveAndRewindTargets", "validated_rollback_target", "session_rollback_execution_plan", Effect::Pure),
    ],
);

/// Compile-time wired S11 session rollback target validation, inheritance & task partitioning chip.

pub fn s11_session_rollback_and_rerun_plan<'a>() -> impl CompositeChip<SessionRollbackPlanContext<'a>, SessionRollbackPlanRequest, SessionRollbackExecutionPlan, > {
    Chain2::new(
        &CHIP_CHAIN_S11_SESSION_ROLLBACK_AND_RERUN_PLAN,
        validate_rollback_target_and_inheritance,
        classify_rollback_archive_and_rewind_targets,
    )
}

pub fn rewind_shared_main_journal_entries(
    jentries: Vec<JournalEntry>,
    cutoff_ts: &str,
    target_content: &str,
    mirrored_window_ms: i64,
) -> Vec<JournalEntry> {
    let cutoff_dt = parse_utc_rfc3339(cutoff_ts);
    let mut filtered: Vec<JournalEntry> = jentries
        .into_iter()
        .filter(|e| !ts_is_at_or_after_cutoff(&e.ts, cutoff_ts))
        .collect();
    let matches_mirrored_input = !target_content.is_empty()
        && filtered.last().is_some_and(|e| {
            let kind_ok = cmp::eq(e.kind.as_str(), "task.input");
            let within_window = cutoff_dt
                .zip(parse_utc_rfc3339(&e.ts))
                .is_some_and(|(c, t)| {
                    let d = c.signed_duration_since(t).num_milliseconds();
                    (0..=mirrored_window_ms).contains(&d)
                });
            let txt = e
                .data
                .get("rawUserText")
                .or_else(|| e.data.get("text"))
                .or_else(|| e.data.get("directive"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            logic::and3(kind_ok, within_window, txt == target_content)
        });
    matches_mirrored_input
        .then(|| {
            filtered.pop().map(|popped| {
                let pop_dt = parse_utc_rfc3339(&popped.ts);
                while let Some(prev) = filtered.last() {
                    let kind_ok = ["task.reopened", "task.queued", "task.started"]
                        .contains(&prev.kind.as_str());
                    let close_in_time = logic::and(
                        kind_ok,
                        pop_dt.zip(parse_utc_rfc3339(&prev.ts)).is_some_and(|(p, t)| {
                            let d = p.signed_duration_since(t).num_milliseconds();
                            (0..=mirrored_window_ms).contains(&d)
                        }),
                    );
                    let Some(()) = close_in_time.then_some(()) else {
                        break;
                    };
                    filtered.pop();
                }
            });
        })
        .unwrap_or(());
    filtered
}

pub fn select_post_cutoff_child_archives(
    all_tasks: &HashMap<String, Arc<TaskSnapshot>>,
    agent_key: &str,
    cutoff_ts: &str,
    archived_task_ids: &HashSet<String>,
    rewound_set: &HashSet<String>,
) -> Vec<String> {
    all_tasks
        .values()
        .filter(|t| !t.archived && !archived_task_ids.contains(&t.task_id))
        .filter(|t| {
            let from_parent = t
                .parent_task_id
                .as_deref()
                .is_some_and(|pid| archived_task_ids.contains(pid) || rewound_set.contains(pid));
            let created_by_agent = t.creator_id.as_deref() == Some(agent_key);
            (from_parent || created_by_agent) && ts_is_at_or_after_cutoff(&t.created_at, cutoff_ts)
        })
        .map(|t| t.task_id.clone())
        .collect()
}

