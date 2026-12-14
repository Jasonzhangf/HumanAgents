use ha_types::ModelEvent;
use std::future::Future;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FirstResponseState {
    Waiting { heartbeats: u64 },
    Received,
}

pub(crate) fn is_valid_first_response(event: &ModelEvent) -> bool {
    match event {
        ModelEvent::FirstToken => false,
        ModelEvent::TextDelta { delta } | ModelEvent::ReasoningDelta { delta } => {
            !delta.trim().is_empty()
        }
        ModelEvent::ToolCall { .. } => true,
        ModelEvent::Completed {
            text, tool_calls, ..
        } => !text.trim().is_empty() || !tool_calls.is_empty(),
        ModelEvent::Error { .. } => false,
    }
}

#[derive(Clone)]
pub(crate) struct FirstResponseSignal(tokio::sync::watch::Sender<FirstResponseState>);

impl FirstResponseSignal {
    pub(crate) fn notify(&self) {
        self.0.send_if_modified(|state| {
            if matches!(state, FirstResponseState::Received) {
                false
            } else {
                *state = FirstResponseState::Received;
                true
            }
        });
    }

    pub(crate) fn heartbeat(&self) {
        self.0.send_if_modified(|state| match state {
            FirstResponseState::Waiting { heartbeats } => {
                *heartbeats = heartbeats.saturating_add(1);
                true
            }
            FirstResponseState::Received => false,
        });
    }

    pub(crate) fn is_received(&self) -> bool {
        matches!(*self.0.borrow(), FirstResponseState::Received)
    }
}

pub(crate) fn first_response_signal() -> (
    FirstResponseSignal,
    tokio::sync::watch::Receiver<FirstResponseState>,
) {
    let (sender, receiver) =
        tokio::sync::watch::channel(FirstResponseState::Waiting { heartbeats: 0 });
    (FirstResponseSignal(sender), receiver)
}

pub(crate) async fn wait_until_first_response<F>(
    timeout: Duration,
    mut first_response: tokio::sync::watch::Receiver<FirstResponseState>,
    request: F,
) -> bool
where
    F: Future<Output = ()>,
{
    tokio::pin!(request);
    let max_deadline = tokio::time::Instant::now() + timeout.saturating_mul(6);
    let mut deadline = std::cmp::min(tokio::time::Instant::now() + timeout, max_deadline);
    loop {
        if matches!(*first_response.borrow(), FirstResponseState::Received) {
            request.await;
            return false;
        }
        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);
        tokio::select! {
            biased;
            changed = first_response.changed() => {
                if changed.is_err() {
                    request.await;
                    return false;
                }
                let st = *first_response.borrow_and_update();
                if matches!(st, FirstResponseState::Received) {
                    request.await;
                    return false;
                }
                // Live keepalive heartbeat received while waiting: reset silence timer up to max_deadline.
                deadline = std::cmp::min(tokio::time::Instant::now() + timeout, max_deadline);
            }
            _ = &mut request => return false,
            _ = &mut sleep => return true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_response_releases_deadline_while_long_stream_continues() {
        let (signal, rx) = first_response_signal();
        let timed_out = wait_until_first_response(Duration::from_millis(10), rx, async move {
            signal.notify();
            tokio::time::sleep(Duration::from_millis(20)).await;
        })
        .await;
        assert!(!timed_out);
    }

    #[tokio::test]
    async fn missing_first_response_hits_deadline() {
        let (_signal, rx) = first_response_signal();
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        struct DropMark(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropMark {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let request_dropped = dropped.clone();
        let timed_out = wait_until_first_response(Duration::from_millis(1), rx, async move {
            let _mark = DropMark(request_dropped);
            std::future::pending::<()>().await;
        })
        .await;
        assert!(timed_out);
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn continuous_heartbeats_extend_wait_past_timeout_until_notify() {
        let (signal, rx) = first_response_signal();
        let timed_out = wait_until_first_response(Duration::from_millis(40), rx, async move {
            for _ in 0..4 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                signal.heartbeat();
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
            signal.notify();
            tokio::time::sleep(Duration::from_millis(55)).await;
        })
        .await;
        assert!(!timed_out);
    }

    #[tokio::test]
    async fn single_heartbeat_followed_by_silence_still_times_out() {
        let (signal, rx) = first_response_signal();
        let timed_out = wait_until_first_response(Duration::from_millis(25), rx, async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            signal.heartbeat();
            std::future::pending::<()>().await;
        })
        .await;
        assert!(timed_out);
    }

    #[tokio::test]
    async fn endless_heartbeats_without_notify_hit_max_deadline_ceiling() {
        let (signal, rx) = first_response_signal();
        let timed_out = wait_until_first_response(Duration::from_millis(15), rx, async move {
            loop {
                tokio::time::sleep(Duration::from_millis(5)).await;
                signal.heartbeat();
            }
        })
        .await;
        assert!(timed_out);
    }

    #[test]
    fn empty_content_does_not_count_as_first_response() {
        assert!(!is_valid_first_response(&ModelEvent::TextDelta {
            delta: String::new()
        }));
        assert!(!is_valid_first_response(&ModelEvent::TextDelta {
            delta: " \t\n".into()
        }));
        assert!(!is_valid_first_response(&ModelEvent::ReasoningDelta {
            delta: String::new()
        }));
        assert!(!is_valid_first_response(&ModelEvent::FirstToken));
        assert!(!is_valid_first_response(&ModelEvent::Completed {
            text: String::new(),
            tool_calls: vec![],
            usage: None
        }));
    }
}
