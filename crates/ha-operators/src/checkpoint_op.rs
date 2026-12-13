use ha_types::{
    CheckpointData, CompressedCheckpoint, JournalSink, KernelError, TaskSnapshot, TaskStage,
};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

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
    if input.summary.trim().is_empty() {
        return Err(KernelError::Invalid(
            "checkpoint requires a nonempty summary".into(),
        ));
    }
    let turn_count = if let Some(snap) = store.rebuild_task_snapshot(task_id) {
        if let Some(existing) = current_terminal_checkpoint(&snap, &input.outcome) {
            // An explicit handoff can refine a provisional result of this turn.
            // Keep its identity, evidence and recovery data. A closed result is final.
            if snap.stage == Some(TaskStage::Closed) || existing.summary == input.summary {
                return Ok(existing.clone());
            }
            let edit = BTreeMap::from([
                (
                    "checkpointId".into(),
                    Value::String(existing.checkpoint_id.clone()),
                ),
                ("summary".into(), Value::String(input.summary)),
            ]);
            store.append(&store.journal_path(task_id), "checkpoint.edited", edit)?;
            return store
                .rebuild_task_snapshot(task_id)
                .and_then(|s| {
                    s.checkpoints
                        .into_iter()
                        .find(|c| c.checkpoint_id == existing.checkpoint_id)
                })
                .ok_or_else(|| {
                    KernelError::Invalid(format!("missing updated checkpoint for {task_id}"))
                });
        }
        let terminal =
            crate::status_projection_op::classify_task_status(snap.status).terminal_outcome_str;
        if (snap.stage == Some(TaskStage::Closed) || terminal.is_some())
            && terminal != Some(input.outcome.as_str())
            && crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE
                .iter()
                .any(|r| r.outcome == input.outcome)
        {
            return Err(KernelError::Invalid(format!(
                "checkpoint {} conflicts with task {task_id} status {:?}",
                input.outcome, snap.status
            )));
        }
        snap.turn_count
    } else {
        input.turn_count
    };
    let title = derive_checkpoint_title(&input.summary, input.compressed.as_ref());
    let detail = derive_checkpoint_detail(&input.summary, input.compressed.as_ref());
    let ckpt = CheckpointData {
        checkpoint_id: format!("ckpt-{}", Uuid::new_v4()),
        outcome: input.outcome,
        title,
        summary: input.summary,
        detail,
        created_at: chrono::Utc::now().to_rfc3339(),
        turn_count,
        compressed: input.compressed,
        recovery_state: input.recovery_state,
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
    store.append(&store.journal_path(task_id), "checkpoint", btree)?;
    Ok(ckpt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_store::JsonlStore;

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
