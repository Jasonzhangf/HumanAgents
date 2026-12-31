// @evolution:slow-bedrock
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
    pub policy_version: Option<String>,
    pub tool_schema_version: Option<String>,
}

pub(super) const PROMPT_PRESENTED: &str = "checkpoint.prompt_presented";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TailRef {
    retained_steps: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_schema_version: Option<String>,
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
        Ok(serde_json::json!({
            "compactTail": TailRef {
                retained_steps,
                artifact_id,
                policy_version: Some(ha_types::CURRENT_POLICY_VERSION.to_string()),
                tool_schema_version: Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION.to_string()),
            }
        }))
    }

    /// Atomically persists a lossless overflow blob (e.g. full tool trace output or full
    /// checkpoint detail) under `<task_dir>/blobs/<safe_filename>` so inline records stay
    /// bounded while raw data remains 100% recoverable on demand.
    pub fn persist_task_blob(
        &self,
        task_id: &str,
        filename: &str,
        content: &str,
    ) -> Result<std::path::PathBuf, KernelError> {
        let safe_name = ha_types::sanitize_agent_dir_key(filename);
        let clean = safe_name.trim_matches('.');
        if clean.is_empty() || clean.contains("..") {
            return Err(KernelError::Invalid(format!(
                "invalid task blob filename: {filename}"
            )));
        }
        let dir = self.task_dir(task_id).join("blobs");
        std::fs::create_dir_all(&dir)?;
        let target = dir.join(clean);
        let tmp = dir.join(format!(".{clean}.{}.tmp", Uuid::new_v4()));
        std::fs::write(&tmp, content.as_bytes())?;
        std::fs::rename(&tmp, &target)?;
        Ok(target)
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
            policy_version: reference.policy_version.or_else(|| checkpoint.policy_version.clone()),
            tool_schema_version: reference
                .tool_schema_version
                .or_else(|| checkpoint.tool_schema_version.clone()),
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

    /// Hierarchical compression: every 100 unindexed checkpoints OR >=75% of context_window_tokens.
    pub fn ensure_hierarchical_checkpoint_index(
        &self,
        task_id: &str,
        estimated_context_tokens: usize,
        context_window_tokens: usize,
    ) -> Result<Vec<CheckpointIndexLayer>, KernelError> {
        self.ensure_hierarchical_checkpoint_index_with_tunables(
            task_id,
            estimated_context_tokens,
            context_window_tokens,
            100,
            75,
        )
    }

    /// Parameterized hierarchical checkpoint index compression guarded by a per-path lock
    /// across read-index -> compute -> append.
    pub fn ensure_hierarchical_checkpoint_index_with_tunables(
        &self,
        task_id: &str,
        estimated_context_tokens: usize,
        context_window_tokens: usize,
        batch_size: usize,
        compact_threshold_percent: u8,
    ) -> Result<Vec<CheckpointIndexLayer>, KernelError> {
        let batch_size = batch_size.max(1);
        let threshold_pct = compact_threshold_percent.clamp(1, 100) as usize;
        let idx_path = self.checkpoint_index_path(task_id);
        self.with_path_lock(&idx_path, || {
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
                        start: if first.created_at.is_empty() {
                            snap.created_at.clone()
                        } else {
                            first.created_at.clone()
                        },
                        end: if last.created_at.is_empty() {
                            snap.updated_at.clone()
                        } else {
                            last.created_at.clone()
                        },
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
                self.append_unlocked(&idx_path, "checkpoint.index", btree)?;
                layers.push(layer);
                Ok(())
            };

            let mut cursor = 0usize;
            while unindexed.len().saturating_sub(cursor) >= batch_size {
                write_batch(
                    &unindexed[cursor..cursor + batch_size],
                    IndexCompressionTrigger::Checkpoint100,
                )?;
                cursor += batch_size;
            }
            let remaining = &unindexed[cursor..];
            let threshold_tokens = context_window_tokens.saturating_mul(threshold_pct) / 100;
            if estimated_context_tokens >= threshold_tokens && remaining.len() > 10 {
                write_batch(&remaining[..remaining.len() - 10], IndexCompressionTrigger::Context80pct)?;
            }
            Ok(layers)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_ref_deserializes_legacy_and_roundtrips_version_fields() {
        let legacy: TailRef = serde_json::from_str(r#"{"retainedSteps":2,"artifactId":"abc"}"#)
            .expect("legacy TailRef must deserialize cleanly");
        assert_eq!(legacy.retained_steps, 2);
        assert_eq!(legacy.artifact_id.as_deref(), Some("abc"));
        assert_eq!(legacy.policy_version, None);
        assert_eq!(legacy.tool_schema_version, None);

        let serialized_legacy = serde_json::to_value(&legacy).expect("serialize legacy TailRef");
        assert!(serialized_legacy.get("policyVersion").is_none());
        assert!(serialized_legacy.get("toolSchemaVersion").is_none());

        let versioned = TailRef {
            retained_steps: 3,
            artifact_id: None,
            policy_version: Some(ha_types::CURRENT_POLICY_VERSION.to_string()),
            tool_schema_version: Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION.to_string()),
        };
        let encoded = serde_json::to_value(&versioned).expect("serialize versioned TailRef");
        assert_eq!(
            encoded.get("policyVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_POLICY_VERSION)
        );
        assert_eq!(
            encoded.get("toolSchemaVersion").and_then(Value::as_str),
            Some(ha_types::CURRENT_TOOL_SCHEMA_VERSION)
        );
    }
}

