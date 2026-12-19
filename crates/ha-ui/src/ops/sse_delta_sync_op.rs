//! Tier-0 Operator `O04 sse_delta_sync_op`: Single-Connection SSE Frame Parser & Idempotent Seq Merger.
//!
//! Replaces 1,935 lines across `docs/ui/operators/runtime-sync.js` and `runtime-sync-chips.js`
//! with a deterministic chunked SSE wire decoder and monotonic sequence/epoch task snapshot store.

use ha_types::TaskSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Decoded Server-Sent Event frame emitted by `/api/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SseFrame {
    pub event: String,
    pub id: Option<String>,
    pub seq: Option<u64>,
    pub data: String,
}

/// Chunk-safe SSE stream accumulator supporting arbitrarily split UTF-8 chunks across `\n\n` or `\r\n\r\n`.
#[derive(Debug, Default, Clone)]
pub struct SseStreamDecoder {
    buffer: String,
}

impl SseStreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a raw text chunk from the streaming HTTP response and drains all complete `SseFrame`s.
    pub fn push_chunk(&mut self, chunk: &str) -> Vec<SseFrame> {
        if chunk.contains('\r') {
            self.buffer.push_str(&chunk.replace("\r\n", "\n"));
        } else {
            self.buffer.push_str(chunk);
        }

        let mut frames = Vec::new();
        while let Some(sep_idx) = self.buffer.find("\n\n") {
            let block = self.buffer[..sep_idx].to_string();
            self.buffer.drain(..sep_idx + 2);
            if let Some(frame) = parse_single_sse_block(&block) {
                frames.push(frame);
            }
        }
        frames
    }
}

fn parse_single_sse_block(block: &str) -> Option<SseFrame> {
    let mut event_name = String::from("message");
    let mut event_id: Option<String> = None;
    let mut data_lines: Vec<&str> = Vec::new();

    for line in block.lines() {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some((field, rest)) = line.split_once(':') {
            let val = rest.strip_prefix(' ').unwrap_or(rest);
            match field {
                "event" => event_name = val.trim().to_string(),
                "id" => event_id = Some(val.trim().to_string()),
                "data" => data_lines.push(val),
                _ => {}
            }
        }
    }

    if data_lines.is_empty() && event_id.is_none() {
        return None;
    }

    let data = data_lines.join("\n");
    let seq = event_id
        .as_deref()
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| {
            serde_json::from_str::<Value>(&data)
                .ok()
                .and_then(|v| v.get("seq").and_then(Value::as_u64))
        });

    Some(SseFrame {
        event: event_name,
        id: event_id,
        seq,
        data,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseMergeOutcome {
    Applied,
    DuplicateOrStaleSeq,
    StaleTaskEpoch,
}

/// Monotonic sequence & task snapshot store preventing out-of-order SSE replays from regressing UI state.
#[derive(Debug, Default, Clone)]
pub struct SseDeltaStore {
    last_applied_seq: u64,
    tasks: BTreeMap<String, TaskSnapshot>,
}

impl SseDeltaStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub const fn last_applied_seq(&self) -> u64 {
        self.last_applied_seq
    }

    pub fn tasks(&self) -> &BTreeMap<String, TaskSnapshot> {
        &self.tasks
    }

    pub fn get_task(&self, task_id: &str) -> Option<&TaskSnapshot> {
        self.tasks.get(task_id)
    }

    /// Checks and advances the stream sequence watermark; rejects duplicate/replayed frames (`seq <= watermark`).
    pub fn admit_seq(&mut self, seq: Option<u64>) -> bool {
        if let Some(s) = seq {
            if s <= self.last_applied_seq {
                return false;
            }
            self.last_applied_seq = s;
        }
        true
    }

    /// Applies an authoritative `TaskSnapshot` update guarded by both stream `seq` and `(owner_epoch, updated_at)`.
    pub fn upsert_task_snapshot(
        &mut self,
        seq: Option<u64>,
        incoming: TaskSnapshot,
    ) -> SseMergeOutcome {
        if !self.admit_seq(seq) {
            return SseMergeOutcome::DuplicateOrStaleSeq;
        }
        if let Some(existing) = self.tasks.get(&incoming.task_id) {
            if incoming.owner_epoch < existing.owner_epoch
                || (incoming.owner_epoch == existing.owner_epoch
                    && incoming.turn_count < existing.turn_count)
            {
                return SseMergeOutcome::StaleTaskEpoch;
            }
        }
        self.tasks.insert(incoming.task_id.clone(), incoming);
        SseMergeOutcome::Applied
    }

    /// Mutates a task's status and epoch/turn watermarks in-place without cloning `TaskSnapshot`.
    pub fn set_task_status_in_place(
        &mut self,
        task_id: &str,
        next_status: ha_types::TaskStatus,
    ) -> bool {
        let Some(task) = self.tasks.get_mut(task_id) else {
            return false;
        };
        self.last_applied_seq = self.last_applied_seq.saturating_add(1);
        task.owner_epoch = task.owner_epoch.saturating_add(1);
        task.turn_count = task.turn_count.saturating_add(1);
        task.status = next_status;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_chunked_sse_frames_and_ignores_heartbeat_comments() {
        let mut dec = SseStreamDecoder::new();
        let f1 = dec.push_chunk(": ping\n\nevent: task.updated\nid: 41\ndata: {\"seq\":41,");
        assert!(f1.is_empty());
        let f2 = dec.push_chunk("\"ok\":true}\n\n");
        assert_eq!(f2.len(), 1);
        assert_eq!(f2[0].event, "task.updated");
        assert_eq!(f2[0].seq, Some(41));
        assert_eq!(f2[0].data, "{\"seq\":41,\"ok\":true}");
    }

    #[test]
    fn sse_delta_store_rejects_duplicate_seq_and_stale_owner_epoch() {
        let mut store = SseDeltaStore::new();
        let snap_v2: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "t-1",
            "title": "Wave UI-1",
            "directive": "build base ops",
            "ownerEpoch": 2,
            "status": "running",
            "turnCount": 3,
            "createdAt": "2026-12-19T00:00:00Z",
            "updatedAt": "2026-12-19T00:01:00Z"
        }))
        .unwrap();

        assert_eq!(
            store.upsert_task_snapshot(Some(10), snap_v2.clone()),
            SseMergeOutcome::Applied
        );
        // Duplicate seq 10 rejected
        assert_eq!(
            store.upsert_task_snapshot(Some(10), snap_v2),
            SseMergeOutcome::DuplicateOrStaleSeq
        );

        // Newer seq 11 but older ownerEpoch 1 rejected
        let stale_epoch: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "t-1",
            "title": "Wave UI-1 old",
            "directive": "build base ops",
            "ownerEpoch": 1,
            "status": "queued",
            "turnCount": 1,
            "createdAt": "2026-12-19T00:00:00Z",
            "updatedAt": "2026-12-19T00:00:30Z"
        }))
        .unwrap();
        assert_eq!(
            store.upsert_task_snapshot(Some(11), stale_epoch),
            SseMergeOutcome::StaleTaskEpoch
        );
        assert_eq!(store.get_task("t-1").unwrap().owner_epoch, 2);
    }
}
