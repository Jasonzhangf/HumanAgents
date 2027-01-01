//! Pre-encoded `Bytes` SSE replay ring broadcaster (`sinceSeq` catch-up, byte-budget
//! eviction retaining at least 1 newest frame, and `Gap -> resync`).

use axum::response::sse::Event;
use futures_util::stream::{self, Stream};
use mini_config::{
    EventScope, SseFrame, SseReplayOutcome, SseReplayRing, SSE_REPLAY_RING_CAPACITY,
    SSE_REPLAY_RING_MAX_BYTES,
};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, watch};
use tokio::time::{interval, Duration};
use tokio_stream::wrappers::{errors::BroadcastStreamRecvError, BroadcastStream};
use tokio_stream::StreamExt;

/// Shared SSE broadcaster backed by byte-capped `mini_config::SseReplayRing`.
#[derive(Clone)]
pub struct SseBroadcaster {
    ring: Arc<Mutex<SseReplayRing>>,
    tx: broadcast::Sender<SseFrame>,
    shutdown_tx: watch::Sender<bool>,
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
        let (tx, _) = broadcast::channel(capacity.max(8_192));
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            ring: Arc::new(Mutex::new(SseReplayRing::with_limits(capacity, max_bytes))),
            tx,
            shutdown_tx,
        }
    }

    /// Signal every active SSE stream to close immediately (used during graceful shutdown).
    pub fn close_all(&self) {
        self.shutdown_tx.send_replace(true);
    }

    /// Subscribe to the shutdown signal so SSE streams terminate promptly.
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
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

fn build_initial_sse_frames(
    sse: &SseBroadcaster,
    tasks_version: u64,
    boot_id: &str,
    since_opt: Option<u64>,
    boot_mismatch: bool,
) -> (Vec<(&'static str, Option<u64>, String)>, u64) {
    if boot_mismatch {
        let latest = sse.latest_seq();
        let replay_since = since_opt.unwrap_or(0);
        let lagged = latest.saturating_sub(replay_since).max(1);
        let snap = json!({
            "tasksVersion": tasks_version,
            "lagged": lagged,
            "seq": latest,
            "latestSeq": latest,
            "resync": true,
            "bootId": boot_id,
        });
        return (vec![("snapshot", None, snap.to_string())], latest);
    }

    let Some(since_seq) = since_opt else {
        let latest = sse.latest_seq();
        let snap = json!({
            "tasksVersion": tasks_version,
            "seq": latest,
            "latestSeq": latest,
            "bootId": boot_id,
        });
        return (vec![("snapshot", None, snap.to_string())], latest);
    };

    match sse.replay_since(since_seq) {
        SseReplayOutcome::Gap(gap) => {
            let lagged = gap.latest_seq.saturating_sub(gap.requested_since).max(1);
            let snap = json!({
                "tasksVersion": tasks_version,
                "lagged": lagged,
                "seq": gap.latest_seq,
                "latestSeq": gap.latest_seq,
                "requestedSince": gap.requested_since,
                "oldestRetained": gap.oldest_retained,
                "resync": true,
                "bootId": boot_id,
            });
            (vec![("snapshot", None, snap.to_string())], gap.latest_seq)
        }
        SseReplayOutcome::Replay { frames, latest_seq } => {
            let mut out = Vec::with_capacity(frames.len() + 1);
            let replayed = frames.len();
            for f in frames {
                let data = String::from_utf8_lossy(&f.json_bytes).into_owned();
                out.push(("update", Some(f.seq), data));
            }
            let caught_up = json!({
                "kind": "stream.caught_up",
                "seq": latest_seq,
                "replayed": replayed,
                "bootId": boot_id,
            });
            out.push(("update", Some(latest_seq), caught_up.to_string()));
            (out, latest_seq)
        }
    }
}

/// Build legacy `ha-ui` / `docs/ui/v2/index.html` compatible SSE events:
/// - `event: snapshot` on fresh connect or boot/gap resync (with `tasksVersion`, `bootId`, `seq`/`latestSeq`).
/// - `event: update` (with `id: <seq>` and JSON body containing `"kind"`) for replayed, live, and `stream.caught_up` frames.
/// - `event: heartbeat` every 10s so browser `lastStreamActivityAt` stays fresh.
pub fn build_legacy_sse_stream(
    sse: &SseBroadcaster,
    get_tasks_version: impl Fn() -> u64 + Send + Sync + 'static,
    boot_id: String,
    params: &BTreeMap<String, String>,
    headers: &axum::http::HeaderMap,
) -> impl Stream<Item = Result<Event, Infallible>> {
    // Subscribe BEFORE reading `latest_seq` / `replay_since` to eliminate race gaps.
    let rx = sse.subscribe();
    let tasks_version = get_tasks_version();
    let since_opt = params
        .get("sinceSeq")
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| {
            headers
                .get("last-event-id")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
        });
    let boot_mismatch = params
        .get("bootId")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|client_boot| client_boot != boot_id);

    let (raw_events, start_seq) =
        build_initial_sse_frames(sse, tasks_version, &boot_id, since_opt, boot_mismatch);
    let mut initial_events: Vec<Result<Event, Infallible>> = raw_events
        .into_iter()
        .map(|(ev_name, id_opt, data)| {
            let mut ev = Event::default().event(ev_name);
            if let Some(id) = id_opt {
                ev = ev.id(id.to_string());
            }
            Ok(ev.data(data))
        })
        .collect();
    if initial_events.is_empty() {
        let snap = json!({
            "tasksVersion": tasks_version,
            "seq": start_seq,
            "latestSeq": start_seq,
            "bootId": boot_id,
        });
        initial_events.push(Ok(Event::default().event("snapshot").data(snap.to_string())));
    }

    let last_seq = Arc::new(AtomicU64::new(start_seq));
    let boot_live = boot_id;
    let live = BroadcastStream::new(rx).filter_map(move |item| match item {
        Ok(f) => {
            if f.seq <= last_seq.fetch_max(f.seq, Ordering::SeqCst) {
                return None;
            }
            let data = String::from_utf8_lossy(&f.json_bytes).into_owned();
            Some(Ok(Event::default().event("update").id(f.seq.to_string()).data(data)))
        }
        Err(BroadcastStreamRecvError::Lagged(skipped)) => {
            let snap = json!({
                "lagged": skipped,
                "resync": true,
                "tasksVersion": get_tasks_version(),
                "bootId": boot_live,
            });
            Some(Ok(Event::default().event("snapshot").data(snap.to_string())))
        }
    });
    let heartbeat = stream::unfold(interval(Duration::from_secs(10)), |mut iv| async move {
        iv.tick().await;
        let payload = json!({ "ts": crate::util::now_ms() });
        Some((
            Ok::<Event, Infallible>(Event::default().event("heartbeat").data(payload.to_string())),
            iv,
        ))
    });

    let combined = Box::pin(futures_util::stream::select(live, heartbeat));
    let shutdown_rx = sse.subscribe_shutdown();
    let bounded = stream::unfold((combined, shutdown_rx), |(mut inner, mut rx)| async move {
        if *rx.borrow() {
            return None;
        }
        tokio::select! {
            item = inner.next() => item.map(|ev| (ev, (inner, rx))),
            changed = rx.changed() => match changed {
                Ok(()) if !*rx.borrow() => inner.next().await.map(|ev| (ev, (inner, rx))),
                _ => None,
            }
        }
    });

    stream::iter(initial_events).chain(bounded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn close_all_terminates_open_sse_stream_immediately() {
        let sse = SseBroadcaster::new(64);
        let params = BTreeMap::new();
        let headers = axum::http::HeaderMap::new();
        let stream = build_legacy_sse_stream(&sse, || 1, "boot-test".into(), &params, &headers);
        tokio::pin!(stream);
        let first = stream.next().await;
        assert!(first.is_some(), "initial snapshot must arrive");

        sse.close_all();
        let after = tokio::time::timeout(Duration::from_millis(500), stream.next()).await;
        assert!(
            matches!(after, Ok(None)),
            "expected stream to terminate promptly after close_all, got {after:?}"
        );
    }

    #[test]
    fn fresh_connect_emits_clean_snapshot_and_evicted_reconnect_emits_gap_with_seq() {
        let sse = SseBroadcaster::with_limits(4, 1024 * 1024);
        for i in 0..10 {
            sse.publish("task.updated", EventScope::default(), &json!({ "i": i }))
                .expect("publish");
        }
        assert_eq!(sse.latest_seq(), 10);

        // Fresh connect (no sinceSeq) must emit clean snapshot with seq & latestSeq, NO resync/lagged.
        let (fresh_frames, fresh_seq) =
            build_initial_sse_frames(&sse, 7, "boot-1", None, false);
        assert_eq!(fresh_seq, 10);
        assert_eq!(fresh_frames.len(), 1);
        assert_eq!(fresh_frames[0].0, "snapshot");
        let fresh_val: serde_json::Value =
            serde_json::from_str(&fresh_frames[0].2).expect("parse fresh snapshot");
        assert_eq!(fresh_val["tasksVersion"], 7);
        assert_eq!(fresh_val["seq"], 10);
        assert_eq!(fresh_val["latestSeq"], 10);
        assert!(fresh_val.get("resync").is_none(), "fresh connect must not set resync");
        assert!(fresh_val.get("lagged").is_none(), "fresh connect must not set lagged");

        // Reconnect with evicted sinceSeq=1 must emit Gap resync carrying both seq and latestSeq.
        let (gap_frames, gap_seq) =
            build_initial_sse_frames(&sse, 7, "boot-1", Some(1), false);
        assert_eq!(gap_seq, 10);
        assert_eq!(gap_frames.len(), 1);
        assert_eq!(gap_frames[0].0, "snapshot");
        let gap_val: serde_json::Value =
            serde_json::from_str(&gap_frames[0].2).expect("parse gap snapshot");
        assert_eq!(gap_val["resync"], true);
        assert_eq!(gap_val["seq"], 10);
        assert_eq!(gap_val["latestSeq"], 10);
        assert!(gap_val["lagged"].as_u64().is_some_and(|n| n >= 1));

        // Verify raised defaults match rel-mini-0.2.0 constants.
        assert_eq!(SSE_REPLAY_RING_CAPACITY, 4_096);
        assert_eq!(SSE_REPLAY_RING_MAX_BYTES, 4 * 1024 * 1024);
    }
}
