use ha_types::{
    CheckpointData, CompressedCheckpoint, JournalSink, KernelError, TaskSnapshot, TaskStage,
};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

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
    outcomes: &[crate::status_projection_op::TaskOutcomeClassificationRow],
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
            task_outcome: appsdk_table_engine::find_rule(outcomes, |r| r.outcome == input.outcome)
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
    let ckpt = CheckpointData { turn_count, ..input };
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
    use ha_store::JsonlStore;

    #[test]
    fn conflicting_outcomes_never_append_a_checkpoint() {
        use crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE as OUTCOMES;
        let dir = std::env::temp_dir().join(format!("ha-ckpt-conflict-{}", Uuid::new_v4()));
        let store = JsonlStore::new(&dir);
        let path = store.journal_path("conflict");
        store.append(&path, "task.created", BTreeMap::from([
            ("title".into(), Value::from("conflict")),
            ("directive".into(), Value::from("work")),
        ])).unwrap();
        store.append(&path, "task.closed", BTreeMap::from([
            ("outcome".into(), Value::from("succeeded")),
        ])).unwrap();
        let checkpoint = store.append(&path, "checkpoint", BTreeMap::from([
            ("outcome".into(), Value::from("failed")),
        ])).unwrap();
        let before = std::fs::read(&path).unwrap();
        let failed = OUTCOMES.iter().find(|r| r.outcome == "failed").unwrap();
        let result = commit_with_outcomes(&store, "conflict", prepare_checkpoint(CommitCheckpointInput {
            outcome: "failed".into(), summary: "cannot replace success".into(),
            turn_count: 0, compressed: None, recovery_state: None,
        }).0, &[*failed, *failed], None);
        let after = std::fs::read(&path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        use crate::context_op::layers::boundary_from_session;
        assert!(matches!(boundary_from_session(&checkpoint, &[*failed, *failed], false),
            Err(KernelError::Invalid(ref code)) if code == "TABLE_RULE_AMBIGUOUS"));
        assert_eq!(boundary_from_session(&checkpoint, &[], false).unwrap(), None);
        assert_eq!(boundary_from_session(&checkpoint, OUTCOMES, false).unwrap(), Some(true));
        assert!(matches!(result, Err(KernelError::Invalid(ref code)) if code == "TABLE_RULE_AMBIGUOUS"), "{result:?}");
        assert_eq!(before, after);
    }

    #[test]
    fn gate_checkpoint_3layer_contract() {
        let dir = std::env::temp_dir().join(format!("ha-ckpt-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = JsonlStore::new(&dir);
        let long_purpose = "这是一个超过五十个字的长目标描述用于验证三层检查点标题自动截断与语义摘要生成逻辑是否严格生效并保留完整详情";
        let ckpt = commit_checkpoint(
            &store,
            "t-ckpt",
            CommitCheckpointInput {
                turn_count: 1,
                outcome: "succeeded".into(),
                summary: "目标/过程/结果完整总结".into(),
                compressed: Some(CompressedCheckpoint {
                    summary: "目标/过程/结果完整总结".into(),
                    purpose: Some(long_purpose.into()),
                    process: Some("step1 -> step2".into()),
                    result: Some("全部验证通过".into()),
                    key_facts: vec![],
                    artifacts: vec![],
                    file_changes: vec![],
                }),
                recovery_state: None,
            },
        )
        .unwrap();
        assert!(!ckpt.title.is_empty());
        assert!(
            ckpt.title.chars().count() <= 50,
            "title must be <= 50 chars, got {}",
            ckpt.title.chars().count()
        );
        assert_eq!(ckpt.summary, "目标/过程/结果完整总结");
        assert!(ckpt.detail.contains("全部验证通过"));
        assert!(!ckpt.created_at.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
