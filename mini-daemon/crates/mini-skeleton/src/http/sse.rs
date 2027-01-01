//! Pre-encoded `Bytes` SSE replay ring broadcaster (`sinceSeq` catch-up, byte-budget
//! eviction retaining at least 1 newest frame, and `Gap -> resync`).

use mini_config::{
    EventScope, SseFrame, SseReplayOutcome, SseReplayRing, SSE_REPLAY_RING_CAPACITY,
    SSE_REPLAY_RING_MAX_BYTES,
};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// Shared SSE broadcaster backed by byte-capped `mini_config::SseReplayRing`.
#[derive(Clone)]
pub struct SseBroadcaster {
    ring: Arc<Mutex<SseReplayRing>>,
    tx: broadcast::Sender<SseFrame>,
}

impl Default for SseBroadcaster {
    fn default() -> Self {
        Self::with_limits(SSE_REPLAY_RING_CAPACITY, SSE_REPLAY_RING_MAX_BYTES)
    }
}

impl SseBroadcaster {
    pub fn new(capacity: usize) -> Self {
        Self::with_limits(capacity, SSE_REPLAY_RING_MAX_BYTES)
    }

    pub fn with_limits(capacity: usize, max_bytes: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(64));
        Self {
            ring: Arc::new(Mutex::new(SseReplayRing::with_limits(capacity, max_bytes))),
            tx,
        }
    }

    pub fn latest_seq(&self) -> u64 {
        self.ring
            .lock()
            .map(|r| r.latest_seq())
            .unwrap_or(0)
    }

    pub fn total_bytes(&self) -> usize {
        self.ring
            .lock()
            .map(|r| r.total_bytes())
            .unwrap_or(0)
    }

    /// Encode, retain in byte-capped replay ring, and broadcast an event frame to live SSE clients.
    pub fn publish<T: Serialize>(
        &self,
        kind: &'static str,
        scope: EventScope,
        payload: &T,
    ) -> Result<SseFrame, String> {
        let mut ring = self
            .ring
            .lock()
            .map_err(|_| "sse replay ring lock poisoned".to_string())?;
        let seq = ring.allocate_seq();
        let frame = SseFrame::encode(seq, kind, scope, payload)
            .map_err(|e| format!("encode sse frame `{kind}` failed: {e}"))?;
        ring.push(frame.clone());
        drop(ring);
        if self.tx.receiver_count() > 0 {
            if let Err(err) = self.tx.send(frame.clone()) {
                crate::util::log_warn("sse broadcast send failed", err);
            }
        }
        Ok(frame)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SseFrame> {
        self.tx.subscribe()
    }

    pub fn replay_since(&self, since_seq: u64) -> SseReplayOutcome {
        match self.ring.lock() {
            Ok(ring) => ring.replay_since(since_seq),
            Err(_) => SseReplayOutcome::Replay {
                frames: Vec::new(),
                latest_seq: 0,
            },
        }
    }
}
