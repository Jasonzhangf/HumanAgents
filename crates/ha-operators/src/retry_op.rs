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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderCongestionSignal {
    RateLimited,
    TimeoutOrOverload,
    NonCongestion,
    Success,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProviderCongestionState {
    pub level: u32,
    pub recovery_success_streak: u32,
    pub cooldown_until_ms: u64,
    pub max_inflight_cap: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCongestionPolicyRule {
    pub signal: ProviderCongestionSignal,
    pub target_level: Option<u32>,
    pub required_success_streak: u32,
    pub base_cooldown_ms: u64,
    pub max_inflight_cap: usize,
    pub clear_cooldown: bool,
    pub keep_existing: bool,
}

// @table:decisions object=ProviderCongestionPolicy module=retry_op
pub const PROVIDER_CONGESTION_POLICY_TABLE: &[ProviderCongestionPolicyRule] = &[
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::RateLimited,
        target_level: Some(1),
        required_success_streak: 0,
        base_cooldown_ms: 5_000,
        max_inflight_cap: 2,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::RateLimited,
        target_level: Some(2),
        required_success_streak: 0,
        base_cooldown_ms: 10_000,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::RateLimited,
        target_level: Some(3),
        required_success_streak: 0,
        base_cooldown_ms: 20_000,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::RateLimited,
        target_level: Some(4),
        required_success_streak: 0,
        base_cooldown_ms: 40_000,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::RateLimited,
        target_level: Some(5),
        required_success_streak: 0,
        base_cooldown_ms: 60_000,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        target_level: Some(1),
        required_success_streak: 0,
        base_cooldown_ms: 3_000,
        max_inflight_cap: 3,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        target_level: Some(2),
        required_success_streak: 0,
        base_cooldown_ms: 6_000,
        max_inflight_cap: 2,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        target_level: Some(3),
        required_success_streak: 0,
        base_cooldown_ms: 12_000,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        target_level: Some(4),
        required_success_streak: 0,
        base_cooldown_ms: 24_000,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::TimeoutOrOverload,
        target_level: Some(5),
        required_success_streak: 0,
        base_cooldown_ms: 45_000,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::NonCongestion,
        target_level: None,
        required_success_streak: 0,
        base_cooldown_ms: 0,
        max_inflight_cap: 0,
        clear_cooldown: false,
        keep_existing: true,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::Success,
        target_level: Some(0),
        required_success_streak: 8,
        base_cooldown_ms: 0,
        max_inflight_cap: 0,
        clear_cooldown: true,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::Success,
        target_level: Some(1),
        required_success_streak: 4,
        base_cooldown_ms: 0,
        max_inflight_cap: 6,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::Success,
        target_level: Some(2),
        required_success_streak: 2,
        base_cooldown_ms: 0,
        max_inflight_cap: 3,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::Success,
        target_level: Some(3),
        required_success_streak: 2,
        base_cooldown_ms: 0,
        max_inflight_cap: 2,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::Success,
        target_level: Some(4),
        required_success_streak: 1,
        base_cooldown_ms: 0,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
    ProviderCongestionPolicyRule {
        signal: ProviderCongestionSignal::Success,
        target_level: Some(5),
        required_success_streak: 1,
        base_cooldown_ms: 0,
        max_inflight_cap: 1,
        clear_cooldown: false,
        keep_existing: false,
    },
];

pub fn evaluate_provider_congestion_transition(
    prev: ProviderCongestionState,
    signal: ProviderCongestionSignal,
    now_ms: u64,
    jitter_seed: u64,
) -> Result<ProviderCongestionState, String> {
    if signal == ProviderCongestionSignal::Success && prev.level == 0 {
        return Ok(ProviderCongestionState::default());
    }
    let target_level = match signal {
        ProviderCongestionSignal::RateLimited | ProviderCongestionSignal::TimeoutOrOverload => {
            prev.level.saturating_add(1).min(5)
        }
        ProviderCongestionSignal::NonCongestion => prev.level.min(5),
        ProviderCongestionSignal::Success => prev.level.saturating_sub(1).min(5),
    };
    let rule = appsdk_table_engine::find_rule(PROVIDER_CONGESTION_POLICY_TABLE, |r| {
        r.signal == signal && r.target_level.map_or(true, |lvl| lvl == target_level)
    })
    .map_err(|code| format!("PROVIDER_CONGESTION_POLICY_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "PROVIDER_CONGESTION_POLICY_TABLE missing rule for ({signal:?}, level={target_level})"
        )
    })?;
    if rule.keep_existing {
        return Ok(prev);
    }
    if signal == ProviderCongestionSignal::Success {
        let next_streak = prev.recovery_success_streak.saturating_add(1);
        if next_streak < rule.required_success_streak {
            return Ok(ProviderCongestionState {
                level: prev.level,
                recovery_success_streak: next_streak,
                cooldown_until_ms: prev.cooldown_until_ms.min(now_ms),
                max_inflight_cap: prev.max_inflight_cap,
            });
        }
    }
    let cooldown_until_ms = if rule.clear_cooldown {
        0
    } else if rule.base_cooldown_ms > 0 {
        let jitter_pct = 80 + (jitter_seed % 41);
        let jittered_ms = (rule.base_cooldown_ms.saturating_mul(jitter_pct) / 100).max(1);
        prev.cooldown_until_ms
            .max(now_ms.saturating_add(jittered_ms))
    } else {
        prev.cooldown_until_ms.min(now_ms)
    };
    Ok(ProviderCongestionState {
        level: target_level,
        recovery_success_streak: 0,
        cooldown_until_ms,
        max_inflight_cap: rule.max_inflight_cap,
    })
}

pub fn compute_effective_retry_delay_ms(
    attempt: usize,
    base_delay_ms: u64,
    shared_cooldown_remaining_ms: u64,
    is_congestion: bool,
    jitter_seed: u64,
) -> u64 {
    let effective_base = if is_congestion {
        base_delay_ms.max(4_000)
    } else {
        base_delay_ms
    };
    let local_ms =
        compute_backoff_delay_ms(attempt, effective_base, DEFAULT_MAX_BACKOFF_MS, jitter_seed);
    if shared_cooldown_remaining_ms > 0 {
        let stagger_ms = 250 + (jitter_seed % 1_500);
        let staggered_shared = shared_cooldown_remaining_ms.saturating_add(stagger_ms);
        local_ms
            .max(staggered_shared)
            .min(DEFAULT_MAX_BACKOFF_MS + 1_750)
    } else {
        local_ms
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RetryBudget {
    max: usize,
    used: usize,
}

impl Default for RetryBudget {
    fn default() -> Self {
        Self::new(MAX_TRANSIENT_RETRIES)
    }
}

impl RetryBudget {
    pub const fn new(max: usize) -> Self {
        Self { max, used: 0 }
    }

    pub const fn used(&self) -> usize {
        self.used
    }

    pub const fn exhausted(&self) -> bool {
        self.used >= self.max
    }

    pub fn admit(&mut self, retryable: bool) -> Option<usize> {
        if !retryable || self.used >= self.max {
            return None;
        }
        self.used += 1;
        Some(self.used)
    }

    pub fn reset(&mut self) {
        self.used = 0;
    }
}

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
    let jitter_pct = 80 + (jitter_seed % 41);
    (raw_ms.saturating_mul(jitter_pct) / 100).max(1)
}

pub fn retry_delay_ms(attempt: usize, base_delay_ms: u64) -> u64 {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    compute_backoff_delay_ms(attempt, base_delay_ms, DEFAULT_MAX_BACKOFF_MS, seed)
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
    let mut budget = RetryBudget::new(max_retries);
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

    #[test]
    fn provider_congestion_policy_table_covers_all_signals_levels_and_recovery() {
        let mut st = ProviderCongestionState::default();
        // Level 1..=5 escalation under RateLimited (jitter_seed = 20 -> 100%)
        let expected_rl = [(1, 5_000, 2), (2, 10_000, 1), (3, 20_000, 1), (4, 40_000, 1), (5, 60_000, 1)];
        for &(lvl, cd_ms, cap) in &expected_rl {
            st = evaluate_provider_congestion_transition(
                st,
                ProviderCongestionSignal::RateLimited,
                1_000,
                20,
            )
            .unwrap();
            assert_eq!(st.level, lvl);
            assert_eq!(st.max_inflight_cap, cap);
            assert_eq!(st.cooldown_until_ms, 1_000 + cd_ms);
        }
        // Monotonic cooldown preservation: another failure at level 5 with smaller remaining never shortens cooldown
        let shorter = evaluate_provider_congestion_transition(
            ProviderCongestionState {
                level: 5,
                recovery_success_streak: 0,
                cooldown_until_ms: 90_000,
                max_inflight_cap: 1,
            },
            ProviderCongestionSignal::TimeoutOrOverload,
            10_000,
            20,
        )
        .unwrap();
        assert_eq!(shorter.cooldown_until_ms, 90_000);

        // NonCongestion leaves state unchanged
        let keep = evaluate_provider_congestion_transition(
            st,
            ProviderCongestionSignal::NonCongestion,
            2_000,
            20,
        )
        .unwrap();
        assert_eq!(keep, st);

        // TimeoutOrOverload levels 1..=5
        let mut t_st = ProviderCongestionState::default();
        for &(lvl, cd_ms, cap) in &[(1, 3_000, 3), (2, 6_000, 2), (3, 12_000, 1), (4, 24_000, 1), (5, 45_000, 1)] {
            t_st = evaluate_provider_congestion_transition(
                t_st,
                ProviderCongestionSignal::TimeoutOrOverload,
                5_000,
                20,
            )
            .unwrap();
            assert_eq!(t_st.level, lvl);
            assert_eq!(t_st.max_inflight_cap, cap);
            assert_eq!(t_st.cooldown_until_ms, 5_000 + cd_ms);
        }

        // Smooth window-gated AIMD recovery on Success:
        // 5->4 (1 ok, cap 1), 4->3 (2 ok, cap 2), 3->2 (2 ok, cap 3), 2->1 (4 ok, cap 6), 1->0 (8 ok, cap 0)
        let recovery_schedule = [
            (4, 0, 1, 61_000),
            (4, 1, 1, 61_000),
            (3, 0, 2, 61_000),
            (3, 1, 2, 61_000),
            (2, 0, 3, 61_000),
            (2, 1, 3, 61_000),
            (2, 2, 3, 61_000),
            (2, 3, 3, 61_000),
            (1, 0, 6, 61_000),
            (1, 1, 6, 61_000),
            (1, 2, 6, 61_000),
            (1, 3, 6, 61_000),
            (1, 4, 6, 61_000),
            (1, 5, 6, 61_000),
            (1, 6, 6, 61_000),
            (1, 7, 6, 61_000),
            (0, 0, 0, 0),
        ];
        for &(exp_lvl, exp_streak, exp_cap, exp_cd) in &recovery_schedule {
            st = evaluate_provider_congestion_transition(
                st,
                ProviderCongestionSignal::Success,
                70_000,
                20,
            )
            .unwrap();
            assert_eq!(st.level, exp_lvl);
            assert_eq!(st.recovery_success_streak, exp_streak);
            assert_eq!(st.max_inflight_cap, exp_cap);
            assert_eq!(st.cooldown_until_ms, exp_cd);
        }

        // Staggered effective retry delay honors both congestion base and shared cooldown + stagger
        let delayed = compute_effective_retry_delay_ms(1, 2_000, 9_000, true, 20);
        assert_eq!(delayed, 9_270);
        let fast_non_cong = compute_effective_retry_delay_ms(1, 2_000, 0, false, 20);
        assert_eq!(fast_non_cong, 2_000);
    }
}
