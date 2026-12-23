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

