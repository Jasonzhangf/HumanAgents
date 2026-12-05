use std::future::Future;
use std::time::Duration;
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub struct RetryError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

impl std::fmt::Display for RetryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RetryError {}

/// Retries transient/retryable errors up to `max_retries` (default 10) with capped exponential backoff.
pub async fn run_with_retry<T, F, Fut, OnRetry>(
    max_retries: usize,
    base_delay_ms: u64,
    op: F,
    on_retry: OnRetry,
) -> Result<T, RetryError>
where
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = Result<T, RetryError>>,
    OnRetry: FnMut(usize, u64, &RetryError),
{
    run_with_retry_cancelable(max_retries, base_delay_ms, None, op, on_retry).await
}

/// Retries transient/retryable errors up to `max_retries` while honoring immediate cancellation via `abort_rx`.
pub async fn run_with_retry_cancelable<T, F, Fut, OnRetry>(
    max_retries: usize,
    base_delay_ms: u64,
    mut abort_rx: Option<watch::Receiver<bool>>,
    mut op: F,
    mut on_retry: OnRetry,
) -> Result<T, RetryError>
where
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = Result<T, RetryError>>,
    OnRetry: FnMut(usize, u64, &RetryError),
{
    let aborted_err = || RetryError {
        code: "task.aborted".into(),
        message: "task cancelled".into(),
        retryable: false,
    };
    let mut attempt = 0usize;
    loop {
        if abort_rx.as_ref().map(|rx| *rx.borrow()).unwrap_or(false) {
            return Err(aborted_err());
        }
        let op_res = if let Some(ref mut rx) = abort_rx {
            tokio::select! {
                biased;
                _ = async {
                    while !*rx.borrow() {
                        if rx.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                } => return Err(aborted_err()),
                res = op(attempt) => res,
            }
        } else {
            op(attempt).await
        };

        match op_res {
            Ok(val) => return Ok(val),
            Err(err) => {
                if !err.retryable || attempt >= max_retries {
                    return Err(err);
                }
                attempt += 1;
                let shift = (attempt - 1).min(5) as u32;
                let raw_ms = (base_delay_ms.saturating_mul(1u64 << shift)).min(15_000);
                // +/-20% jitter using subsec nanos to avoid synchronized thundering-herd retries
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos() as u64)
                    .unwrap_or(0);
                let jitter_pct = 80 + (nanos % 41); // 80..=120
                let delay_ms = (raw_ms.saturating_mul(jitter_pct) / 100).max(1);
                on_retry(attempt, delay_ms, &err);
                if let Some(ref mut rx) = abort_rx {
                    tokio::select! {
                        biased;
                        _ = async {
                            while !*rx.borrow() {
                                if rx.changed().await.is_err() {
                                    std::future::pending::<()>().await;
                                }
                            }
                        } => return Err(aborted_err()),
                        _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                    }
                } else {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn retries_transient_errors_up_to_limit_and_succeeds() {
        let calls = AtomicUsize::new(0);
        let res = run_with_retry(
            10,
            1,
            |_| async {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n < 3 {
                    Err(RetryError {
                        code: "provider.429".into(),
                        message: "rate limited".into(),
                        retryable: true,
                    })
                } else {
                    Ok("ok")
                }
            },
            |_, _, _| {},
        )
        .await;
        assert_eq!(res.unwrap(), "ok");
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn halts_immediately_on_non_retryable_error() {
        let calls = AtomicUsize::new(0);
        let err = run_with_retry(
            10,
            1,
            |_| async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err::<(), _>(RetryError {
                    code: "provider.400".into(),
                    message: "bad request".into(),
                    retryable: false,
                })
            },
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "provider.400");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn cancels_immediately_during_backoff_sleep() {
        let (tx, rx) = watch::channel(false);
        let started = std::time::Instant::now();
        let tx_bg = tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let _ = tx_bg.send(true);
        });
        let err = run_with_retry_cancelable(
            10,
            10_000,
            Some(rx),
            |_| async {
                Err::<(), _>(RetryError {
                    code: "provider.429".into(),
                    message: "rate limited".into(),
                    retryable: true,
                })
            },
            |_, _, _| {},
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "task.aborted");
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
