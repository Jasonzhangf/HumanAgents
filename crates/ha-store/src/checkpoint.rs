use crate::JsonlStore;
use chrono::Utc;
use ha_types::{CheckpointData, CheckpointIndexLayer, IndexCompressionTrigger, KernelError, TimeRange};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use uuid::Uuid;

impl JsonlStore {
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
