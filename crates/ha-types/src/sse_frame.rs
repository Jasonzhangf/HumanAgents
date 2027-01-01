//! Pre-encoded immutable SSE frames and the ordered bounded replay ring.
//!
//! One frame is serialized once at the event producer into immutable `Bytes`; every
//! subscriber clones only the frame handle (reference-count bump), and reconnect
//! catch-up streams the already-encoded payload without rebuilding `serde_json::Value`.

use bytes::Bytes;
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::Arc;

/// Maximum number of recent frames retained for `Last-Event-ID` / `sinceSeq` catch-up.
pub const SSE_REPLAY_RING_CAPACITY: usize = 2_048;

/// Maximum cumulative encoded byte size retained by `SseReplayRing` before evicting oldest frames.
pub const SSE_REPLAY_RING_MAX_BYTES: usize = 8 * 1024 * 1024;

/// Optional routing scope carried on a frame for stream-boundary filters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventScope {
    pub project_id: Option<Arc<str>>,
    pub agent_key: Option<Arc<str>>,
}

impl EventScope {
    pub fn from_project_agent(project_id: Option<&str>, agent_key: Option<&str>) -> Self {
        Self {
            project_id: project_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(Arc::<str>::from),
            agent_key: agent_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(Arc::<str>::from),
        }
    }
}

/// A single immutable, pre-encoded runtime event frame.
///
/// `json_bytes` is the complete SSE payload `{"seq":N,"kind":"...","data":...}`.
/// Cloning is O(1): one ref-counted `Bytes` handle plus metadata.
#[derive(Clone, Debug)]
pub struct SseFrame {
    pub seq: u64,
    pub kind: &'static str,
    pub project_id: Option<Arc<str>>,
    pub agent_key: Option<Arc<str>>,
    pub json_bytes: Bytes,
}

#[derive(Serialize)]
struct FrameEnvelope<'a, T: Serialize> {
    seq: u64,
    kind: &'a str,
    data: &'a T,
}

impl SseFrame {
    /// Encode one frame from a typed payload. The payload is serialized exactly once.
    pub fn encode<T: Serialize>(
        seq: u64,
        kind: &'static str,
        scope: EventScope,
        payload: &T,
    ) -> Result<Self, serde_json::Error> {
        let mut bytes = Vec::with_capacity(256);
        serde_json::to_writer(
            &mut bytes,
            &FrameEnvelope {
                seq,
                kind,
                data: payload,
            },
        )?;
        Ok(Self {
            seq,
            kind,
            project_id: scope.project_id,
            agent_key: scope.agent_key,
            json_bytes: Bytes::from(bytes),
        })
    }

    /// Decode the event data for consumers that still need a `Value` view (e.g. ACP).
    pub fn data_value(&self) -> Option<serde_json::Value> {
        serde_json::from_slice::<serde_json::Value>(&self.json_bytes)
            .ok()
            .and_then(|mut frame| frame.get_mut("data").map(serde_json::Value::take))
    }
}

/// Why a requested reconnect sequence cannot be served from the ring.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SseReplayGap {
    pub requested_since: u64,
    pub oldest_retained: u64,
    pub latest_seq: u64,
}

/// Result of attempting ordered replay after `since_seq`.
#[derive(Clone, Debug)]
pub enum SseReplayOutcome {
    Replay { frames: Vec<SseFrame>, latest_seq: u64 },
    Gap(SseReplayGap),
}

/// Ordered bounded ring of pre-encoded frames.
#[derive(Debug)]
pub struct SseReplayRing {
    cap: usize,
    max_bytes: usize,
    total_bytes: usize,
    next_seq: u64,
    frames: VecDeque<SseFrame>,
}

impl SseReplayRing {
    pub fn new(cap: usize) -> Self {
        Self::with_limits(cap, SSE_REPLAY_RING_MAX_BYTES)
    }

    pub fn with_limits(cap: usize, max_bytes: usize) -> Self {
        Self {
            cap: cap.max(1),
            max_bytes: max_bytes.max(1),
            total_bytes: 0,
            next_seq: 0,
            frames: VecDeque::new(),
        }
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn latest_seq(&self) -> u64 {
        self.next_seq
    }

    /// Allocate the next monotonic sequence number.
    pub fn allocate_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        self.next_seq
    }

    /// Append a frame and evict the oldest frames when count or byte limits are exceeded.
    pub fn push(&mut self, frame: SseFrame) {
        self.total_bytes = self.total_bytes.saturating_add(frame.json_bytes.len());
        self.frames.push_back(frame);
        while self.frames.len() > self.cap
            || (self.total_bytes > self.max_bytes && self.frames.len() > 1)
        {
            if let Some(evicted) = self.frames.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.json_bytes.len());
            }
        }
    }

    /// Frames strictly newer than `since_seq` if the ring still covers the gap.
    ///
    /// A `since_seq > latest_seq` request indicates the server restarted (or stream cursor reset)
    /// while a client kept a higher sequence number from a previous process lifetime; treat it as
    /// a `Gap` so reconnecting clients trigger a full resync instead of silently freezing.
    pub fn replay_since(&self, since_seq: u64) -> SseReplayOutcome {
        let latest_seq = self.latest_seq();
        if since_seq == latest_seq {
            return SseReplayOutcome::Replay {
                frames: Vec::new(),
                latest_seq,
            };
        }
        if since_seq > latest_seq {
            return SseReplayOutcome::Gap(SseReplayGap {
                requested_since: since_seq,
                oldest_retained: self.frames.front().map(|f| f.seq).unwrap_or(latest_seq),
                latest_seq,
            });
        }
        let oldest_retained = self.frames.front().map(|f| f.seq);
        let covered = oldest_retained.is_none_or(|oldest| since_seq.saturating_add(1) >= oldest);
        if !covered {
            return SseReplayOutcome::Gap(SseReplayGap {
                requested_since: since_seq,
                oldest_retained: oldest_retained.unwrap_or(latest_seq),
                latest_seq,
            });
        }
        let frames = self
            .frames
            .iter()
            .filter(|f| f.seq > since_seq)
            .cloned()
            .collect();
        SseReplayOutcome::Replay { frames, latest_seq }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame(ring: &mut SseReplayRing, kind: &'static str, payload: serde_json::Value) -> SseFrame {
        let seq = ring.allocate_seq();
        let f = SseFrame::encode(
            seq,
            kind,
            EventScope::from_project_agent(Some("proj"), Some("agent")),
            &payload,
        )
        .unwrap();
        ring.push(f.clone());
        f
    }

    #[test]
    fn ring_replays_ordered_frames_and_reports_gap() {
        let mut ring = SseReplayRing::new(2);
        frame(&mut ring, "a", json!({"n": 1}));
        frame(&mut ring, "b", json!({"n": 2}));
        frame(&mut ring, "c", json!({"n": 3}));
        assert_eq!(ring.latest_seq(), 3);
        match ring.replay_since(1) {
            SseReplayOutcome::Replay { frames, latest_seq } => {
                assert_eq!(latest_seq, 3);
                assert_eq!(frames.iter().map(|f| f.seq).collect::<Vec<_>>(), vec![2, 3]);
                assert_eq!(frames[1].kind, "c");
                assert_eq!(frames[1].data_value(), Some(json!({"n": 3})));
                let raw: serde_json::Value = serde_json::from_slice(&frames[1].json_bytes).unwrap();
                assert_eq!(raw["seq"], json!(3));
                assert_eq!(raw["kind"], json!("c"));
            }
            other => panic!("expected replay, got {other:?}"),
        }
        match ring.replay_since(0) {
            SseReplayOutcome::Gap(gap) => {
                assert_eq!(gap.requested_since, 0);
                assert_eq!(gap.oldest_retained, 2);
                assert_eq!(gap.latest_seq, 3);
            }
            other => panic!("expected gap, got {other:?}"),
        }
        match ring.replay_since(3) {
            SseReplayOutcome::Replay { frames, .. } => assert!(frames.is_empty()),
            other => panic!("expected empty replay, got {other:?}"),
        }
    }

    #[test]
    fn ring_reports_gap_when_since_seq_exceeds_latest_seq_after_restart() {
        let mut ring = SseReplayRing::new(8);
        match ring.replay_since(50) {
            SseReplayOutcome::Gap(gap) => {
                assert_eq!(gap.requested_since, 50);
                assert_eq!(gap.oldest_retained, 0);
                assert_eq!(gap.latest_seq, 0);
            }
            other => panic!("expected gap on fresh ring, got {other:?}"),
        }
        frame(&mut ring, "a", json!({"n": 1}));
        frame(&mut ring, "b", json!({"n": 2}));
        match ring.replay_since(99) {
            SseReplayOutcome::Gap(gap) => {
                assert_eq!(gap.requested_since, 99);
                assert_eq!(gap.oldest_retained, 1);
                assert_eq!(gap.latest_seq, 2);
            }
            other => panic!("expected gap when since_seq > latest_seq, got {other:?}"),
        }
    }

    #[test]
    fn frame_scope_is_trimmed_and_optional() {
        let scope = EventScope::from_project_agent(Some("  p1 "), Some(""));
        assert_eq!(scope.project_id.as_deref(), Some("p1"));
        assert_eq!(scope.agent_key, None);
    }

    #[test]
    fn ring_evicts_oldest_frames_when_byte_budget_exceeded() {
        let max_bytes = 600;
        let mut ring = SseReplayRing::with_limits(100, max_bytes);
        let f1 = frame(&mut ring, "a", json!({ "pad": "x".repeat(220) }));
        let f2 = frame(&mut ring, "b", json!({ "pad": "y".repeat(220) }));
        let f3 = frame(&mut ring, "c", json!({ "pad": "z".repeat(220) }));
        assert!(f1.json_bytes.len() + f2.json_bytes.len() + f3.json_bytes.len() > max_bytes);
        assert!(
            ring.total_bytes() <= max_bytes,
            "expected total_bytes {} <= {max_bytes}",
            ring.total_bytes()
        );
        match ring.replay_since(0) {
            SseReplayOutcome::Gap(gap) => {
                assert_eq!(gap.requested_since, 0);
                assert_eq!(gap.oldest_retained, f2.seq);
                assert_eq!(gap.latest_seq, f3.seq);
            }
            other => panic!("expected Gap for byte-evicted frame, got {other:?}"),
        }
        match ring.replay_since(f1.seq) {
            SseReplayOutcome::Replay { frames, latest_seq } => {
                assert_eq!(latest_seq, f3.seq);
                assert_eq!(
                    frames.iter().map(|f| f.seq).collect::<Vec<_>>(),
                    vec![f2.seq, f3.seq]
                );
            }
            other => panic!("expected Replay strictly after evicted f1, got {other:?}"),
        }
        // Single frame larger than max_bytes must remain retained as the newest frame.
        let mut single_ring = SseReplayRing::with_limits(10, 64);
        let big = frame(&mut single_ring, "big", json!({ "pad": "w".repeat(200) }));
        assert_eq!(single_ring.total_bytes(), big.json_bytes.len());
        match single_ring.replay_since(0) {
            SseReplayOutcome::Replay { frames, latest_seq } => {
                assert_eq!(latest_seq, big.seq);
                assert_eq!(frames.len(), 1);
                assert_eq!(frames[0].seq, big.seq);
            }
            other => panic!("expected single oversized frame to stay retained, got {other:?}"),
        }
    }
}
