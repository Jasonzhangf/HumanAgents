use ha_types::ModelEvent;
use std::future::Future;
use std::time::Duration;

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
pub(crate) struct FirstResponseSignal(tokio::sync::watch::Sender<bool>);

impl FirstResponseSignal {
    pub(crate) fn notify(&self) {
        self.0.send_replace(true);
    }
}

pub(crate) fn first_response_signal() -> (FirstResponseSignal, tokio::sync::watch::Receiver<bool>) {
    let (sender, receiver) = tokio::sync::watch::channel(false);
    (FirstResponseSignal(sender), receiver)
}

pub(crate) async fn wait_until_first_response<F>(
    timeout: Duration,
    first_response: tokio::sync::watch::Receiver<bool>,
    request: F,
) -> bool
where
    F: Future<Output = ()>,
{
    tokio::pin!(request);
    tokio::pin!(first_response);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    tokio::select! {
        biased;
        _ = first_response.changed() => { request.await; false },
        _ = &mut request => false,
        _ = &mut deadline => true,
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
