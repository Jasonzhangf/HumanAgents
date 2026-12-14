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

pub const DEFAULT_MAX_BACKOFF_MS: u64 = 60_000;
pub const MAX_TRANSIENT_RETRIES: usize = 10;
pub const TRANSIENT_RETRIES_BEFORE_FAILOVER: usize = 3;

/// One submission owns this budget. A new model step or an auxiliary call
/// borrows the same counter, including for its backoff ordinal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryBudget {
    used: usize,
    limit: usize,
}

impl Default for RetryBudget {
    fn default() -> Self {
        Self { used: 0, limit: MAX_TRANSIENT_RETRIES }
    }
}

impl RetryBudget {
    pub fn used(&self) -> usize {
        self.used
    }

    pub fn exhausted(&self) -> bool {
        self.used >= self.limit
    }

    pub(crate) fn consume(&mut self) -> Option<usize> {
        self.admit(true)
    }

    fn admit(&mut self, retryable: bool) -> Option<usize> {
        const ADMITTED: &[(bool, bool)] = &[(true, false)];
        appsdk_table_engine::authorize(ADMITTED, |row| *row == (retryable, self.exhausted()),
            |_| true, "retry denied", |_| Ok(())).ok()?;
        self.used += 1;
        Some(self.used)
    }
}

pub fn retry_delay_ms(attempt: usize, base_delay_ms: u64) -> u64 {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    compute_backoff_delay_ms(attempt, base_delay_ms, DEFAULT_MAX_BACKOFF_MS, seed)
}

/// Computes capped exponential backoff with +/-20% jitter.
/// `attempt` is 1-based (`1, 2, 3, ...`).
pub fn compute_backoff_delay_ms(
    attempt: usize,
    base_delay_ms: u64,
    max_delay_ms: u64,
    jitter_seed: u64,
) -> u64 {
    let shift = attempt.saturating_sub(1).min(6) as u32;
    let raw_ms = base_delay_ms
        .saturating_mul(1u64 << shift)
        .min(max_delay_ms.max(1));
    let jitter_pct = 80 + (jitter_seed % 41); // 80..=120 (+/-20%)
    (raw_ms.saturating_mul(jitter_pct) / 100).max(1)
}

/// Computes task-level consecutive terminal error backoff (5s -> 10s -> 20s -> 40s -> 60s cap).
pub fn compute_task_error_backoff(prev_count: u32) -> (u32, Duration) {
    let next_count = prev_count.saturating_add(1).min(10);
    let shift = next_count.saturating_sub(1).min(4);
    let delay_secs = (5u64.saturating_mul(1u64 << shift)).min(60);
    (next_count, Duration::from_secs(delay_secs))
}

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
    abort_rx: Option<watch::Receiver<bool>>,
    op: F,
    mut on_retry: OnRetry,
) -> Result<T, RetryError>
where
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = Result<T, RetryError>>,
    OnRetry: FnMut(usize, u64, &RetryError),
{
    let mut budget = RetryBudget { used: 0, limit: max_retries };
    run_with_retry_budget(&mut budget, base_delay_ms, abort_rx, op, |attempt, delay, err| {
        on_retry(attempt, delay, err);
        Ok(())
    }).await
}

pub async fn run_with_retry_budget<T, F, Fut, OnRetry>(
    budget: &mut RetryBudget,
    base_delay_ms: u64,
    mut abort_rx: Option<watch::Receiver<bool>>,
    mut op: F,
    mut on_retry: OnRetry,
) -> Result<T, RetryError>
where
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = Result<T, RetryError>>,
    OnRetry: FnMut(usize, u64, &RetryError) -> Result<(), RetryError>,
{
    let aborted_err = || RetryError {
        code: "task.aborted".into(),
        message: "task cancelled".into(),
        retryable: false,
    };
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
                res = op(budget.used()) => res,
            }
        } else {
            op(budget.used()).await
        };

        match op_res {
            Ok(val) => return Ok(val),
            Err(err) => {
                let Some(attempt) = budget.admit(err.retryable) else {
                    return Err(err);
                };
                let delay_ms = retry_delay_ms(attempt, base_delay_ms);
                on_retry(attempt, delay_ms, &err)?;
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

    #[test]
    fn exponential_backoff_grows_and_caps_at_60s() {
        // jitter_seed = 20 -> jitter_pct = 100% (exact base curve)
        assert_eq!(compute_backoff_delay_ms(1, 2_000, DEFAULT_MAX_BACKOFF_MS, 20), 2_000);
        assert_eq!(compute_backoff_delay_ms(2, 2_000, DEFAULT_MAX_BACKOFF_MS, 20), 4_000);
        assert_eq!(compute_backoff_delay_ms(3, 2_000, DEFAULT_MAX_BACKOFF_MS, 20), 8_000);
        assert_eq!(compute_backoff_delay_ms(4, 2_000, DEFAULT_MAX_BACKOFF_MS, 20), 16_000);
        assert_eq!(compute_backoff_delay_ms(5, 2_000, DEFAULT_MAX_BACKOFF_MS, 20), 32_000);
        assert_eq!(compute_backoff_delay_ms(6, 2_000, DEFAULT_MAX_BACKOFF_MS, 20), 60_000);
        assert_eq!(compute_backoff_delay_ms(10, 2_000, DEFAULT_MAX_BACKOFF_MS, 20), 60_000);
        // Jitter bounds (+/-20%)
        assert_eq!(compute_backoff_delay_ms(1, 2_000, DEFAULT_MAX_BACKOFF_MS, 0), 1_600);
        assert_eq!(compute_backoff_delay_ms(1, 2_000, DEFAULT_MAX_BACKOFF_MS, 40), 2_400);
    }
}
