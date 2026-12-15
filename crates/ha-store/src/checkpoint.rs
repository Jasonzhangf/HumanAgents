use crate::JsonlStore;
use chrono::Utc;
use ha_types::{CheckpointData, CheckpointIndexLayer, IndexCompressionTrigger, JournalEntry, KernelError, ModelMessage, TimeRange};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use uuid::Uuid;

/// Only the active handoff's tail is materialized, never an entire task history.
pub struct CheckpointTail {
    pub checkpoint_id: String,
    pub retained_steps: usize,
    pub tail: Vec<ModelMessage>,
    pub prompt_pending: bool,
}

pub(super) const PROMPT_PRESENTED: &str = "checkpoint.prompt_presented";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TailRef {
    retained_steps: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_id: Option<String>,
}

impl JsonlStore {
    fn tail_path(&self, task_id: &str, artifact_id: &str) -> Result<PathBuf, KernelError> {
        let id = Uuid::parse_str(artifact_id)
            .map_err(|err| KernelError::Invalid(format!("invalid checkpoint tail reference: {err}")))?;
        Ok(self.task_dir(task_id).join("checkpoint-tails").join(format!("{id}.json")))
    }

    /// Write once before publishing the checkpoint. The Journal only carries the
    /// reference, so snapshots, search results and checkpoint history stay small.
    pub fn persist_checkpoint_tail(
        &self, task_id: &str, retained_steps: usize, tail: &[ModelMessage],
    ) -> Result<Value, KernelError> {
        let artifact_id = if tail.is_empty() {
            None
        } else {
            let id = Uuid::new_v4().to_string();
            crate::write_json_document(&self.tail_path(task_id, &id)?, tail)?;
            Some(id)
        };
        Ok(serde_json::json!({"compactTail": TailRef { retained_steps, artifact_id }}))
    }

    /// A failed fsync can still leave a visible checkpoint. Never discard a
    /// referenced tail, even if the publishing call returned an error.
    pub fn discard_checkpoint_tail(&self, task_id: &str, recovery: &Value) -> Result<(), KernelError> {
        let Some(id) = recovery.pointer("/compactTail/artifactId").and_then(Value::as_str) else {
            return Ok(());
        };
        let path = self.tail_path(task_id, id)?;
        // Crash-tolerant replay may skip an unreadable record. Removal requires
        // positive evidence that publication did not reach the Journal.
        let journal = std::io::BufReader::new(std::fs::File::open(self.journal_path(task_id))?);
        for entry in serde_json::Deserializer::from_reader(journal).into_iter::<JournalEntry>() {
            let entry = entry?;
            if entry.kind == "checkpoint" && entry.data.get("recoveryState") == Some(recovery) {
                return Ok(());
            }
        }
        std::fs::remove_file(path)?;
        Ok(())
    }

    pub fn checkpoint_tail(
        &self, task_id: &str, checkpoint: &CheckpointData, entries: &[JournalEntry], include_tail: bool,
    ) -> Result<Option<CheckpointTail>, KernelError> {
        let Some(value) = checkpoint.recovery_state.as_ref().and_then(|v| v.get("compactTail")) else {
            return Ok(None);
        };
        let reference: TailRef = serde_json::from_value(value.clone())?;
        if reference.retained_steps > 0 && reference.artifact_id.is_none() {
            return Err(KernelError::Invalid(format!("missing checkpoint tail reference for {task_id}")));
        }
        let tail = match reference.artifact_id.as_deref().filter(|_| include_tail) {
            Some(id) => crate::read_json_document(&self.tail_path(task_id, id)?)?
                .ok_or_else(|| KernelError::Invalid(format!("missing checkpoint tail {id} for {task_id}")))?,
            None => Vec::new(),
        };
        Ok(Some(CheckpointTail {
            checkpoint_id: checkpoint.checkpoint_id.clone(),
            retained_steps: reference.retained_steps,
            tail,
            prompt_pending: !entries.iter().rev().any(|e| e.kind == PROMPT_PRESENTED
                && e.data.get("checkpointId").and_then(Value::as_str) == Some(&checkpoint.checkpoint_id)),
        }))
    }

    pub fn confirm_checkpoint_prompt(&self, task_id: &str, checkpoint_id: &str) -> Result<(), KernelError> {
        self.append(&self.journal_path(task_id), PROMPT_PRESENTED, BTreeMap::from([
            ("checkpointId".into(), Value::String(checkpoint_id.to_owned())),
        ]))?;
        Ok(())
    }

    pub fn checkpoint_index_path(&self, task_id: &str) -> PathBuf {
        let safe: String = task_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
            .collect();
        self.root_dir.join("index").join(format!("ckpt-index-{safe}.jsonl"))
    }

    pub fn get_checkpoint_index_layers(&self, task_id: &str) -> Vec<CheckpointIndexLayer> {
        self.replay(&self.checkpoint_index_path(task_id))
            .into_iter()
            .filter(|e| e.kind == "checkpoint.index")
            .filter_map(|e| {
                let obj = Value::Object(e.data.into_iter().collect());
                serde_json::from_value::<CheckpointIndexLayer>(obj).ok()
            })
            .collect()
    }

    /// Hierarchical compression: every 100 unindexed checkpoints OR >=80% of context_window_tokens.
    pub fn ensure_hierarchical_checkpoint_index(
        &self,
        task_id: &str,
        estimated_context_tokens: usize,
        context_window_tokens: usize,
    ) -> Result<Vec<CheckpointIndexLayer>, KernelError> {
        let Some(snap) = self.rebuild_task_snapshot(task_id) else {
            return Ok(Vec::new());
        };
        let mut layers = self.get_checkpoint_index_layers(task_id);
        if snap.checkpoints.is_empty() {
            return Ok(layers);
        }
        let mut indexed: HashSet<String> = HashSet::new();
        for l in &layers {
            for cid in &l.checkpoint_ids {
                indexed.insert(cid.clone());
            }
        }
        let unindexed: Vec<&CheckpointData> = snap
            .checkpoints
            .iter()
            .filter(|c| !indexed.contains(&c.checkpoint_id))
            .collect();
        let journal_path = self.journal_path(task_id).display().to_string();

        let mut write_batch = |batch: &[&CheckpointData], trigger: IndexCompressionTrigger| -> Result<(), KernelError> {
            if batch.is_empty() {
                return Ok(());
            }
            let first = batch[0];
            let last = batch[batch.len() - 1];
            let highlights: String = batch
                .iter()
                .take(6)
                .map(|c| {
                    let s = c.compressed.as_ref().map(|x| x.summary.as_str()).unwrap_or(c.summary.as_str());
                    format!("[{}/{}] {}", c.checkpoint_id, c.outcome, s.chars().take(80).collect::<String>())
                })
                .collect::<Vec<_>>()
                .join(" ; ");
            let layer = CheckpointIndexLayer {
                index_id: format!("idx-{}-{}", layers.len() + 1, &Uuid::new_v4().simple().to_string()[..6]),
                created_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                trigger,
                count: batch.len(),
                from_checkpoint_id: first.checkpoint_id.clone(),
                to_checkpoint_id: last.checkpoint_id.clone(),
                checkpoint_ids: batch.iter().map(|c| c.checkpoint_id.clone()).collect(),
                time_range: TimeRange {
                    start: snap.created_at.clone(),
                    end: snap.updated_at.clone(),
                },
                summary: format!(
                    "按时间顺序归档 {} 轮 Checkpoint（{}..{}）：{}。原始记录位于 {}。",
                    batch.len(),
                    first.checkpoint_id,
                    last.checkpoint_id,
                    highlights,
                    journal_path
                ),
                source_path: journal_path.clone(),
            };
            let Value::Object(map) = serde_json::to_value(&layer)? else {
                return Ok(());
            };
            let btree: BTreeMap<String, Value> = map.into_iter().collect();
            self.append(&self.checkpoint_index_path(task_id), "checkpoint.index", btree)?;
            layers.push(layer);
            Ok(())
        };

        let mut cursor = 0usize;
        while unindexed.len().saturating_sub(cursor) >= 100 {
            write_batch(&unindexed[cursor..cursor + 100], IndexCompressionTrigger::Checkpoint100)?;
            cursor += 100;
        }
        let remaining = &unindexed[cursor..];
        let threshold_80 = (context_window_tokens * 8) / 10;
        if estimated_context_tokens >= threshold_80 && remaining.len() > 10 {
            write_batch(&remaining[..remaining.len() - 10], IndexCompressionTrigger::Context80pct)?;
        }
        Ok(layers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checkpoint_tail_round_trips_without_copying_payload_into_history() {
        struct Root(PathBuf);
        impl Drop for Root {
            fn drop(&mut self) { std::fs::remove_dir_all(&self.0).unwrap(); }
        }
        let dir = Root(std::env::temp_dir().join(format!("ha-tail-{}", Uuid::new_v4())));
        let store = JsonlStore::new(&dir.0);
        let path = store.journal_path("child");
        let tail: Vec<ModelMessage> = serde_json::from_value(json!([
            {"role":"assistant","content":"private work","toolCalls":[{"callId":"a","name":"read_file","arguments":{"path":"file"}}]},
            {"role":"tool","content":"private result","toolCallId":"a"}
        ])).unwrap();
        let recovery = store.persist_checkpoint_tail("child", 1, &tail).unwrap();
        let checkpoint: CheckpointData = serde_json::from_value(json!({
            "checkpointId":"cp-1","outcome":"continued","summary":"handoff","recoveryState":recovery
        })).unwrap();
        let data = serde_json::from_value(serde_json::to_value(&checkpoint).unwrap()).unwrap();
        store.append(&path, "checkpoint", data).unwrap();
        store.discard_checkpoint_tail("child", &recovery).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("private"));
        drop(store);
        let store = JsonlStore::new(&dir.0);
        let entries = store.replay(&path);
        let restored = store.checkpoint_tail("child", &checkpoint, &entries, true).unwrap().unwrap();
        assert!(restored.prompt_pending);
        assert_eq!(restored.retained_steps, 1);
        assert_eq!(restored.tail, tail);
        store.confirm_checkpoint_prompt("child", "cp-1").unwrap();
        let entries = store.replay(&path);
        let warm = store.checkpoint_tail("child", &checkpoint, &entries, false).unwrap().unwrap();
        assert!(warm.tail.is_empty() && !warm.prompt_pending);
        let mut next = checkpoint.clone();
        next.checkpoint_id = "cp-2".into();
        next.recovery_state = Some(store.persist_checkpoint_tail("child", 0, &[]).unwrap());
        let empty = store.checkpoint_tail("child", &next, &entries, true).unwrap().unwrap();
        assert!(empty.tail.is_empty() && empty.prompt_pending);
        let unpublished = store.persist_checkpoint_tail("child", 1, &tail).unwrap();
        store.discard_checkpoint_tail("child", &unpublished).unwrap();
        next.recovery_state = Some(unpublished);
        assert!(store.checkpoint_tail("child", &next, &entries, true).is_err());
        next.recovery_state = Some(json!({"compactTail":{"retainedSteps":1}}));
        assert!(store.checkpoint_tail("child", &next, &entries, true).is_err());
    }
}
