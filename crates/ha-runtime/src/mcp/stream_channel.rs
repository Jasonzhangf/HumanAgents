//! Bounded byte-quota notification channel for live MCP `events/stream` subscriptions.
//!
//! Mirrors Codex's `EventNotificationTransport` isolation model:
//! - Each subscription gets an independent `EventNotificationSender`/`Receiver` pair.
//! - Queued bytes are strictly capped at `MAX_MCP_EVENT_QUEUED_BYTES` (2 MiB).
//! - Individual notifications exceeding `MAX_MCP_EVENT_NOTIFICATION_BYTES` (1 MiB) are dropped.
//! - Dropping or cancelling `McpLiveEventStream` aborts/cleans up locally without blocking.

use ha_operators::mcp_op::{MAX_MCP_EVENT_NOTIFICATION_BYTES, MAX_MCP_EVENT_QUEUED_BYTES};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

#[derive(Debug, Clone)]
pub struct McpRawEventNotification {
    pub method: String,
    pub params: Value,
}

struct QueuedEventNotification {
    notification: McpRawEventNotification,
    _permit: OwnedSemaphorePermit,
}

#[derive(Clone)]
pub(crate) struct EventNotificationSender {
    tx: mpsc::UnboundedSender<QueuedEventNotification>,
    available_bytes: Arc<Semaphore>,
}

pub(crate) struct EventNotificationReceiver {
    rx: mpsc::UnboundedReceiver<QueuedEventNotification>,
    available_bytes: Arc<Semaphore>,
}

pub(crate) fn event_notification_channel() -> (EventNotificationSender, EventNotificationReceiver) {
    let (tx, rx) = mpsc::unbounded_channel();
    let available_bytes = Arc::new(Semaphore::new(MAX_MCP_EVENT_QUEUED_BYTES));
    (
        EventNotificationSender {
            tx,
            available_bytes: Arc::clone(&available_bytes),
        },
        EventNotificationReceiver {
            rx,
            available_bytes,
        },
    )
}

impl EventNotificationSender {
    pub(crate) fn send_bounded(
        &self,
        notification: McpRawEventNotification,
        byte_len: usize,
    ) -> Result<(), ()> {
        if byte_len > MAX_MCP_EVENT_NOTIFICATION_BYTES {
            eprintln!(
                "[ha-runtime][mcp] discarding oversized event notification ({byte_len} bytes)"
            );
            return Ok(());
        }
        let permit = Arc::clone(&self.available_bytes)
            .try_acquire_many_owned(u32::try_from(byte_len).map_err(|_| ())?)
            .map_err(|_| ())?;
        self.tx
            .send(QueuedEventNotification {
                notification,
                _permit: permit,
            })
            .map_err(|_| ())
    }

    pub(crate) fn send_terminated(&self, reason: &str) {
        let notif = McpRawEventNotification {
            method: "notifications/events/terminated".to_string(),
            params: serde_json::json!({ "reason": reason }),
        };
        if let Ok(permit) = Arc::clone(&self.available_bytes).try_acquire_many_owned(0) {
            if self.tx.send(QueuedEventNotification {
                notification: notif,
                _permit: permit,
            }).is_err() {
                eprintln!("[mcp] event stream subscriber dropped terminated notification");
            }
        }
        self.close();
    }

    pub(crate) fn close(&self) {
        self.available_bytes.close();
    }
}

impl EventNotificationReceiver {
    pub(crate) async fn recv(&mut self) -> Option<McpRawEventNotification> {
        self.rx.recv().await.map(|q| q.notification)
    }
}

impl Drop for EventNotificationReceiver {
    fn drop(&mut self) {
        self.available_bytes.close();
    }
}

pub(crate) type CancelHook = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// Live handle to one active `events/stream` subscription.
/// Dropping or calling `cancel()` immediately tears down the local stream without blocking on queue capacity.
pub struct McpLiveEventStream {
    pub request_id: u64,
    receiver: EventNotificationReceiver,
    on_drop_abort: Option<Box<dyn FnOnce() + Send>>,
    cancel_hook: Option<CancelHook>,
}

impl McpLiveEventStream {
    pub(crate) fn new(
        request_id: u64,
        receiver: EventNotificationReceiver,
        on_drop_abort: Option<Box<dyn FnOnce() + Send>>,
        cancel_hook: Option<CancelHook>,
    ) -> Self {
        Self {
            request_id,
            receiver,
            on_drop_abort,
            cancel_hook,
        }
    }

    pub async fn recv(&mut self) -> Option<McpRawEventNotification> {
        self.receiver.recv().await
    }

    pub async fn cancel(mut self) {
        if let Some(abort) = self.on_drop_abort.take() {
            abort();
        }
        if let Some(hook) = self.cancel_hook.take() {
            hook().await;
        }
    }
}

impl Drop for McpLiveEventStream {
    fn drop(&mut self) {
        if let Some(abort) = self.on_drop_abort.take() {
            abort();
        }
        if let Some(hook) = self.cancel_hook.take() {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(hook());
            }
        }
    }
}
