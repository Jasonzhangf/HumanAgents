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

pub fn commit_checkpoint(
    store: &JsonlStore,
    task_id: &str,
    input: CommitCheckpointInput,
) -> Result<CheckpointData, KernelError> {
    let ckpt = CheckpointData {
        checkpoint_id: format!("ckpt-{}", Uuid::new_v4()),
        outcome: input.outcome,
        summary: input.summary,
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
