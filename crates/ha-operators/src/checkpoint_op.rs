use ha_types::{
    CheckpointData, CompressedCheckpoint, JournalSink, KernelError, MessageRole, ModelMessage,
    TaskSnapshot, TaskStage,
};
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::{cmp, logic, lut, mux};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

pub const AGENT_SAVE_DEFAULT_KEEP_RECENT_STEPS: usize = 3;
pub const ACTIVE_GOAL_ANCHOR_TAG: &str = "<active-goal-anchor>";

#[derive(Debug, Clone, Default)]
pub struct RetainedSaveTail {
    pub retained_steps: usize,
    pub messages: Vec<ModelMessage>,
    pub goal_anchor_preserved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TailGroupAction {
    FlushAndSkip,
    FlushAndStartUser,
    FlushAndStartAssistant,
    AttachAssistantToUser,
    AttachToolToAssistant,
}

// Flags: [is_goal_anchor_user, is_user, is_assistant, is_tool, user_open_without_assistant]
// @table:decisions object=TailRolePairing module=checkpoint_op
const TAIL_GROUP_STEP_TABLE: &[FlagRow<TailGroupAction, 5>] = &[
    FlagRow { when: [IS, ANY, ANY, ANY, ANY], out: TailGroupAction::FlushAndSkip },
    FlagRow { when: [NOT, IS, ANY, ANY, ANY], out: TailGroupAction::FlushAndStartUser },
    FlagRow { when: [NOT, NOT, IS, ANY, IS], out: TailGroupAction::AttachAssistantToUser },
    FlagRow { when: [NOT, NOT, IS, ANY, NOT], out: TailGroupAction::FlushAndStartAssistant },
    FlagRow { when: [NOT, NOT, NOT, IS, ANY], out: TailGroupAction::AttachToolToAssistant },
    FlagRow { when: [NOT, NOT, NOT, NOT, ANY], out: TailGroupAction::FlushAndSkip },
];

#[derive(Default)]
struct TailGroupAcc {
    groups: Vec<Vec<ModelMessage>>,
    open_user: Option<ModelMessage>,
    open_assistant: Option<ModelMessage>,
    open_tools: Vec<ModelMessage>,
}

fn assistant_tool_calls_fully_paired(msg: &ModelMessage, tool_results: &[ModelMessage]) -> bool {
    logic::or(
        msg.tool_calls.is_empty(),
        msg.tool_calls.iter().all(|tc| {
            tool_results
                .iter()
                .any(|res| res.tool_call_id.as_deref() == Some(tc.call_id.as_str()))
        }),
    )
}

fn flush_tail_group(mut acc: TailGroupAcc) -> TailGroupAcc {
    let user = acc.open_user.take();
    let assistant = acc.open_assistant.take();
    let tools = std::mem::take(&mut acc.open_tools);
    let paired_assistant =
        assistant.filter(|a| assistant_tool_calls_fully_paired(a, &tools));
    let mut group = Vec::with_capacity(
        usize::from(user.is_some())
            + mux::mux2(paired_assistant.is_some(), 1 + tools.len(), 0),
    );
    group.extend(user);
    let paired = paired_assistant.map(|a| {
        let mut items = Vec::with_capacity(1 + tools.len());
        items.push(a);
        items.extend(tools);
        items
    });
    group.extend(paired.into_iter().flatten());
    logic::not(group.is_empty()).then(|| acc.groups.push(group));
    acc
}

fn step_tail_group(acc: TailGroupAcc, msg: &ModelMessage) -> TailGroupAcc {
    let is_user = cmp::eq(msg.role, MessageRole::User);
    let is_goal_anchor = logic::and(is_user, msg.content.starts_with(ACTIVE_GOAL_ANCHOR_TAG));
    let is_assistant = cmp::eq(msg.role, MessageRole::Assistant);
    let is_tool = cmp::eq(msg.role, MessageRole::Tool);
    let user_open_without_assistant =
        logic::and(acc.open_user.is_some(), acc.open_assistant.is_none());

    let action = FlagRowPolicy {
        rules: TAIL_GROUP_STEP_TABLE,
    }
    .decide([
        is_goal_anchor,
        is_user,
        is_assistant,
        is_tool,
        user_open_without_assistant,
    ])
    .expect("TAIL_GROUP_STEP_TABLE must be exhaustive and disjoint");

    lut::lookup_value(
        &[
            (
                TailGroupAction::FlushAndSkip,
                flush_and_skip as fn(TailGroupAcc, &ModelMessage) -> TailGroupAcc,
            ),
            (TailGroupAction::FlushAndStartUser, flush_and_start_user),
            (
                TailGroupAction::FlushAndStartAssistant,
                flush_and_start_assistant,
            ),
            (TailGroupAction::AttachAssistantToUser, attach_assistant_to_user),
            (TailGroupAction::AttachToolToAssistant, attach_tool_to_assistant),
        ],
        &action,
    )
    .expect("TailGroupAction dispatch table must stay unique")
    .expect("TailGroupAction dispatch table must be exhaustive")(acc, msg)
}

fn flush_and_skip(acc: TailGroupAcc, _msg: &ModelMessage) -> TailGroupAcc {
    flush_tail_group(acc)
}

fn flush_and_start_user(acc: TailGroupAcc, msg: &ModelMessage) -> TailGroupAcc {
    let mut flushed = flush_tail_group(acc);
    flushed.open_user = Some(msg.clone());
    flushed
}

fn flush_and_start_assistant(acc: TailGroupAcc, msg: &ModelMessage) -> TailGroupAcc {
    let mut flushed = flush_tail_group(acc);
    flushed.open_assistant = Some(msg.clone());
    flushed
}

fn attach_assistant_to_user(mut acc: TailGroupAcc, msg: &ModelMessage) -> TailGroupAcc {
    acc.open_assistant = Some(msg.clone());
    acc
}

fn attach_tool_to_assistant(mut acc: TailGroupAcc, msg: &ModelMessage) -> TailGroupAcc {
    acc.open_assistant
        .is_some()
        .then(|| acc.open_tools.push(msg.clone()));
    acc
}

/// Slices the recent completed conversation steps to retain across an active `checkpoint.save`
/// compaction while keeping tool-call pairing intact and preserving the latest user goal anchor
/// when it differs from `base_directive` and is not already present in the retained tail.
pub fn slice_agent_save_retained_tail(
    messages: &[ModelMessage],
    frozen_len: usize,
    completed_end: usize,
    max_steps: usize,
    max_tail_tokens: usize,
    latest_user_goal: Option<&str>,
    base_directive: &str,
) -> RetainedSaveTail {
    let start = frozen_len.min(messages.len());
    let end = completed_end.min(messages.len()).max(start);
    let live = &messages[start..end];

    let mut groups = flush_tail_group(live.iter().fold(TailGroupAcc::default(), step_tail_group)).groups;

    let keep_from = groups.len().saturating_sub(max_steps);
    let kept_groups = groups.split_off(keep_from);

    let tail_start = mux::mux2_lazy(
        logic::and(cmp::gt(max_tail_tokens, 0), cmp::gt(kept_groups.len(), 1)),
        &kept_groups,
        |gs| {
            let last = gs.len().saturating_sub(1);
            (0..last)
                .find(|&start_idx| {
                    let flat: Vec<ModelMessage> =
                        gs[start_idx..].iter().flatten().cloned().collect();
                    let est = crate::wasm_chips::budget::estimate_messages_tokens_wasm(
                        0, &flat, None,
                    )
                    .unwrap_or(0);
                    cmp::le(est, max_tail_tokens)
                })
                .unwrap_or(last)
        },
        |_| 0,
    );

    let mut retained: Vec<ModelMessage> = kept_groups
        .into_iter()
        .skip(tail_start)
        .flatten()
        .collect();

    let goal_anchor_preserved = latest_user_goal
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || logic::not(base_directive.trim().is_empty()),
            |goal| {
                let already_covered = logic::or(
                    cmp::eq(goal, base_directive.trim()),
                    retained
                        .iter()
                        .any(|m| logic::and(cmp::eq(m.role, MessageRole::User), m.content.contains(goal))),
                );
                logic::not(already_covered).then(|| {
                    retained.insert(
                        0,
                        ModelMessage {
                            role: MessageRole::User,
                            content: format!(
                                "{ACTIVE_GOAL_ANCHOR_TAG}\n当前项目/任务最新用户目标（清场后保留，以最新用户指令为准）：\n{goal}\n</active-goal-anchor>"
                            ),
                            images: Vec::new(),
                            tool_calls: Vec::new(),
                            tool_call_id: None,
                        },
                    );
                });
                true
            },
        );

    let retained_steps = retained
        .iter()
        .filter(|m| cmp::eq(m.role, MessageRole::Assistant))
        .count();

    RetainedSaveTail {
        retained_steps,
        messages: retained,
        goal_anchor_preserved,
    }
}

#[derive(Debug, Clone)]
pub struct CommitCheckpointInput {
    pub outcome: String,
    pub summary: String,
    /// Explicit ordinal for standalone journals without a task. A task's
    /// journal always supplies its own current ordinal, including zero.
    pub turn_count: u64,
    pub compressed: Option<CompressedCheckpoint>,
    pub recovery_state: Option<Value>,
}

/// Only a terminal result for this task's current turn can be reused. Edits
/// change content, never identity. Review/subagent evidence is not a result.
pub fn current_terminal_checkpoint<'a>(
    snap: &'a TaskSnapshot,
    outcome: &str,
) -> Option<&'a CheckpointData> {
    let terminal =
        crate::status_projection_op::classify_task_status(snap.status).terminal_outcome_str?;
    snap.checkpoint
        .as_ref()
        .filter(|c| c.turn_count == snap.turn_count && c.outcome == terminal && terminal == outcome)
}

fn derive_checkpoint_title(summary: &str, compressed: Option<&CompressedCheckpoint>) -> String {
    let raw = compressed
        .and_then(|c| c.purpose.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(summary)
        .replace('\n', " ");
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 50 {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(49).collect();
        s.push('…');
        s
    }
}

fn derive_checkpoint_detail(summary: &str, compressed: Option<&CompressedCheckpoint>) -> String {
    compressed
        .and_then(|c| c.result.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(summary)
        .to_string()
}

pub fn commit_checkpoint(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
) -> Result<CheckpointData, KernelError> {
    commit_checkpoint_with_task_status(store, task_id, input, None)
}

/// Persist the turn result and an explicit nonterminal Task lifecycle effect in
/// the same event, so a crash cannot expose an intermediate successful Task.
pub fn commit_checkpoint_with_task_status(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
    task_status: Option<ha_types::TaskStatus>,
) -> Result<CheckpointData, KernelError> {
    prepare_checkpoint(input).commit(store, task_id, task_status)
}

/// Persist a checkpoint together with fault-tolerant closeout metadata (`learned`,
/// `note`, and `closeoutChecklist`) on the authoritative `CheckpointData` record.
pub fn commit_checkpoint_with_closeout(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
    closeout: ha_types::CloseoutMetadata,
) -> Result<CheckpointData, KernelError> {
    commit_checkpoint_with_task_status_and_closeout(store, task_id, input, None, closeout)
}

/// Persist the turn result, optional nonterminal Task lifecycle effect, and
/// fault-tolerant closeout metadata in a single atomic checkpoint event.
pub fn commit_checkpoint_with_task_status_and_closeout(
    store: &dyn JournalSink,
    task_id: &str,
    input: CommitCheckpointInput,
    task_status: Option<ha_types::TaskStatus>,
    closeout: ha_types::CloseoutMetadata,
) -> Result<CheckpointData, KernelError> {
    let mut prepared = prepare_checkpoint(input);
    prepared.set_closeout_metadata(closeout);
    prepared.commit(store, task_id, task_status)
}

/// Render the same ID, title and result that will be published, without writing
/// a provisional checkpoint or allocating a new identity at commit time.
pub struct PreparedCheckpoint(CheckpointData);

pub fn prepare_checkpoint(input: CommitCheckpointInput) -> PreparedCheckpoint {
    PreparedCheckpoint(CheckpointData {
        checkpoint_id: format!("ckpt-{}", Uuid::new_v4()),
        title: derive_checkpoint_title(&input.summary, input.compressed.as_ref()),
        detail: derive_checkpoint_detail(&input.summary, input.compressed.as_ref()),
        outcome: input.outcome,
        summary: input.summary,
        created_at: chrono::Utc::now().to_rfc3339(),
        turn_count: input.turn_count,
        compressed: input.compressed,
        recovery_state: input.recovery_state,
        policy_version: Some(ha_types::CURRENT_POLICY_VERSION.to_string()),
        tool_schema_version: Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION.to_string()),
        ..Default::default()
    })
}

impl PreparedCheckpoint {
    pub fn data(&self) -> &CheckpointData { &self.0 }

    pub fn set_recovery_state(&mut self, state: Value) {
        self.0.recovery_state = Some(state);
    }

    pub fn set_title(&mut self, title: String) {
        self.0.title = title;
    }

    pub fn set_closeout_metadata(&mut self, meta: ha_types::CloseoutMetadata) {
        self.0.learned = meta.learned.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        self.0.note = meta.note.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        self.0.closeout_checklist = meta.closeout_checklist;
    }

    pub fn set_tree_metadata(
        &mut self,
        parent_checkpoint_id: Option<String>,
        kind: ha_types::CheckpointKind,
        journal_from_seq: Option<u64>,
        journal_to_seq: Option<u64>,
        workspace_fingerprint: Option<ha_types::WorkspaceFingerprint>,
    ) {
        self.0.parent_checkpoint_id = parent_checkpoint_id;
        self.0.kind = kind;
        self.0.journal_from_seq = journal_from_seq;
        self.0.journal_to_seq = journal_to_seq;
        self.0.workspace_fingerprint = workspace_fingerprint;
    }

    pub fn commit(
        self, store: &dyn JournalSink, task_id: &str, task_status: Option<ha_types::TaskStatus>,
    ) -> Result<CheckpointData, KernelError> {
        commit_with_outcomes(
            store,
            task_id,
            self.0,
            crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE,
            task_status,
        )
    }
}

fn commit_with_outcomes(
    store: &dyn JournalSink,
    task_id: &str,
    input: CheckpointData,
    outcomes: &[(&'static str, bool)],
    task_status: Option<ha_types::TaskStatus>,
) -> Result<CheckpointData, KernelError> {
    if input.summary.trim().is_empty() {
        return Err(KernelError::Invalid(
            "checkpoint requires a nonempty summary".into(),
        ));
    }
    let snapshot = store.rebuild_task_snapshot(task_id);
    let turn_count = snapshot.as_ref().map_or(input.turn_count, |s| s.turn_count);
    if let Some(snap) = snapshot.as_ref() {
        use crate::status_projection_op::classify_task_status;
        enum Action { Reuse, Edit, Reject, Append }
        struct Facts {
            closed: bool,
            terminal: Option<&'static str>,
            existing: bool,
            same_summary: bool,
            task_outcome: bool,
        }
        type CommitGuard = fn(&Facts, &str) -> bool;
        const COMMIT: &[(CommitGuard, Action)] = &[
            (|f, _| f.existing && (f.closed || f.same_summary), Action::Reuse),
            (|f, _| f.existing, Action::Edit),
            (|f, outcome| (f.closed || f.terminal.is_some()) && f.task_outcome
                && f.terminal != Some(outcome), Action::Reject),
            (|_, _| true, Action::Append),
        ];
        let existing = current_terminal_checkpoint(snap, &input.outcome);
        let facts = Facts {
            closed: snap.stage == Some(TaskStage::Closed),
            terminal: classify_task_status(snap.status).terminal_outcome_str,
            existing: existing.is_some(),
            same_summary: existing.is_some_and(|c| c.summary == input.summary),
            task_outcome: appsdk_table_engine::find_rule(outcomes, |r| r.0 == input.outcome)
                .map_err(|code| KernelError::Invalid(code.into()))?.is_some(),
        };
        match appsdk_table_engine::decide(&(COMMIT).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let (guard, _) = *__r; guard(&facts, &input.outcome) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("commit policy").1 {
            Action::Reuse => return Ok(existing.expect("reused checkpoint").clone()),
            Action::Edit => {
                // Refine the handoff summary without replacing recovery state or evidence.
                let id = &existing.expect("edited checkpoint").checkpoint_id;
                let unique = |s: &TaskSnapshot| {
                    appsdk_table_engine::find_rule(&s.checkpoints, |c| &c.checkpoint_id == id)
                        .map_err(|code| KernelError::Invalid(code.into()))?
                        .cloned()
                        .ok_or_else(|| KernelError::Invalid(format!("missing checkpoint {id} for {task_id}")))
                };
                unique(snap)?;
                let edit = BTreeMap::from([
                    ("checkpointId".into(), Value::String(id.clone())),
                    ("summary".into(), Value::String(input.summary)),
                ]);
                store.append(&store.journal_path(task_id), "checkpoint.edited", edit)?;
                let updated = store.rebuild_task_snapshot(task_id)
                    .ok_or_else(|| KernelError::UnknownTask(task_id.into()))?;
                return unique(&updated);
            }
            Action::Reject => return Err(KernelError::Invalid(format!(
                "checkpoint {} conflicts with task {task_id} status {:?}", input.outcome, snap.status
            ))),
            Action::Append => {}
        }
    }
    let ckpt = CheckpointData {
        turn_count,
        policy_version: Some(
            input
                .policy_version
                .unwrap_or_else(|| ha_types::CURRENT_POLICY_VERSION.to_string()),
        ),
        tool_schema_version: Some(
            input
                .tool_schema_version
                .unwrap_or_else(|| ha_types::CURRENT_TOOL_SCHEMA_VERSION.to_string()),
        ),
        ..input
    };
    let Value::Object(map) = serde_json::to_value(&ckpt)? else {
        return Err(KernelError::Invalid(
            "failed to serialize checkpoint".into(),
        ));
    };
    let mut btree: BTreeMap<String, Value> = map.into_iter().collect();
    if let Some(status) = task_status {
        btree.insert("taskStatus".into(), serde_json::to_value(status)?);
    }
    // Delivery source policy version travels with the checkpoint that produced the bytes,
    // so replay never has to guess which verification rule applied.
    btree.insert(
        ha_types::DeliveryPolicyVersion::KEY.into(),
        serde_json::to_value(ha_types::DeliveryPolicyVersion::CURRENT)?,
    );
    store.append(&store.journal_path(task_id), "checkpoint", btree)?;
    Ok(ckpt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MemoryJournalSink {
        entries: Mutex<Vec<(String, BTreeMap<String, Value>)>>,
    }

    impl MemoryJournalSink {
        fn new() -> Self {
            Self {
                entries: Mutex::new(Vec::new()),
            }
        }
    }

    impl JournalSink for MemoryJournalSink {
        fn journal_path(&self, task_id: &str) -> std::path::PathBuf {
            std::path::PathBuf::from(format!("{task_id}.jsonl"))
        }

        fn append(
            &self,
            _path: &std::path::Path,
            kind: &str,
            data: BTreeMap<String, Value>,
        ) -> Result<ha_types::JournalEntry, KernelError> {
            let mut guard = self.entries.lock().expect("lock");
            let seq = (guard.len() + 1) as u64;
            guard.push((kind.to_string(), data.clone()));
            Ok(ha_types::JournalEntry {
                seq,
                ts: "2026-12-25T00:00:00Z".to_string(),
                kind: kind.to_string(),
                data,
            })
        }

        fn rebuild_task_snapshot(&self, _task_id: &str) -> Option<TaskSnapshot> {
            None
        }

        fn cas_task_transition_box(
            &self,
            _task_id: &str,
            _expected_epoch: u64,
            _kind: &str,
            _build_data: ha_types::TaskSnapshotBuilder<'_>,
        ) -> Result<(ha_types::JournalEntry, TaskSnapshot), KernelError> {
            Err(KernelError::Invalid("unsupported in unit test".into()))
        }
    }

    #[test]
    fn newly_committed_checkpoint_persists_policy_and_tool_schema_versions() {
        let sink = MemoryJournalSink::new();
        let ckpt = commit_checkpoint(
            &sink,
            "task-version-test",
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "Verified version pinning on commit".into(),
                turn_count: 1,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("commit_checkpoint must succeed");

        assert_eq!(
            ckpt.policy_version.as_deref(),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            ckpt.tool_schema_version.as_deref(),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );

        let guard = sink.entries.lock().expect("lock");
        assert_eq!(guard.len(), 1);
        assert_eq!(guard[0].0, "checkpoint");
        assert_eq!(
            guard[0].1.get("policyVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            guard[0].1.get("toolSchemaVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );
    }

    #[test]
    fn commit_populates_versions_even_when_direct_checkpoint_data_omits_them() {
        let sink = MemoryJournalSink::new();
        let direct = CheckpointData {
            checkpoint_id: "ckpt-direct".into(),
            outcome: "continued".into(),
            summary: "Direct checkpoint commit".into(),
            turn_count: 2,
            ..Default::default()
        };
        let committed = commit_with_outcomes(
            &sink,
            "task-direct",
            direct,
            crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE,
            None,
        )
        .expect("commit_with_outcomes must populate missing versions");

        assert_eq!(
            committed.policy_version.as_deref(),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            committed.tool_schema_version.as_deref(),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );
        let guard = sink.entries.lock().expect("lock");
        assert_eq!(
            guard[0].1.get("policyVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            guard[0].1.get("toolSchemaVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );
    }
}

