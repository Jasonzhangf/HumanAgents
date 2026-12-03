use ha_store::JsonlStore;
use ha_types::{CheckpointData, CompressedCheckpoint, KernelError};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

pub struct CommitCheckpointInput {
    pub outcome: String,
    pub summary: String,
    pub turn_count: u64,
    pub compressed: Option<CompressedCheckpoint>,
    pub recovery_state: Option<Value>,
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
    store: &JsonlStore,
    task_id: &str,
    input: CommitCheckpointInput,
) -> Result<CheckpointData, KernelError> {
    let title = derive_checkpoint_title(&input.summary, input.compressed.as_ref());
    let detail = derive_checkpoint_detail(&input.summary, input.compressed.as_ref());
    let ckpt = CheckpointData {
        checkpoint_id: format!("ckpt-{}", Uuid::new_v4()),
        outcome: input.outcome,
        title,
        summary: input.summary,
        detail,
        created_at: chrono::Utc::now().to_rfc3339(),
        turn_count: input.turn_count,
        compressed: input.compressed,
        recovery_state: input.recovery_state,
    };
    let Value::Object(map) = serde_json::to_value(&ckpt)? else {
        return Err(KernelError::Invalid("failed to serialize checkpoint".into()));
    };
    let btree: BTreeMap<String, Value> = map.into_iter().collect();
    store.append(&store.journal_path(task_id), "checkpoint", btree)?;
    Ok(ckpt)
}
