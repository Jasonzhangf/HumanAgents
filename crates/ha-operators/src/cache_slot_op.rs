//! Pure table-driven cache slot lease pool, ID layering builders, and persistent
//! sticky `x-codex-turn-state` table. Zero I/O and zero internal hashing.

use ha_types::{ProviderProtocol, TaskStage, TaskStatus};
use std::collections::BTreeMap;

/// Idle lease TTL for dynamic cache slots (5 minutes).
pub const SLOT_IDLE_TTL_SECS: u64 = 300;
/// Idle lease TTL in milliseconds.
pub const SLOT_IDLE_TTL_MS: u64 = SLOT_IDLE_TTL_SECS * 1000;

/// Exponential backoff schedule (seconds) for best-effort peer cluster relay failures.
pub const CLUSTER_RELAY_BACKOFF_SECS: &[u64] = &[30, 60, 120, 300];

/// Pure backoff duration in milliseconds for `consecutive_failures` (1-indexed after first failure).
pub fn cluster_relay_backoff_ms(consecutive_failures: u32) -> u64 {
    let idx = consecutive_failures
        .saturating_sub(1)
        .min(CLUSTER_RELAY_BACKOFF_SECS.len().saturating_sub(1) as u32) as usize;
    CLUSTER_RELAY_BACKOFF_SECS[idx].saturating_mul(1000)
}

/// Returns true when a cluster relay target refers to this node or localhost.
pub fn is_local_cluster_relay_target(target_dev: &str, local_node_id: &str) -> bool {
    let target = target_dev.trim();
    target.is_empty()
        || target.eq_ignore_ascii_case("localhost")
        || target == local_node_id.trim()
}

/// Returns `true` iff `current` advanced past `expected.owner_epoch` strictly via
/// mid-turn `task.input` appends while preserving the exact same active running owner
/// (zero intervening ownership handoffs, restarts, or terminal transitions).
pub fn is_midturn_input_only_epoch_advance(
    expected: &ha_types::TaskSnapshot,
    current: &ha_types::TaskSnapshot,
    journal_entries: &[ha_types::JournalEntry],
) -> bool {
    if current.task_id != expected.task_id
        || current.owner_epoch <= expected.owner_epoch
        || current.current_owner != expected.current_owner
        || current.status != TaskStatus::Running
        || current.stage == Some(TaskStage::Closed)
    {
        return false;
    }

    let mut first_advance_idx: Option<usize> = None;
    let mut max_epoch_seen: u64 = 0;

    for (idx, entry) in journal_entries.iter().enumerate() {
        let Some(ep) = entry
            .data
            .get("ownerEpoch")
            .and_then(serde_json::Value::as_u64)
        else {
            continue;
        };
        if ep <= expected.owner_epoch {
            continue;
        }
        if entry.kind != "task.input" {
            return false;
        }
        if first_advance_idx.is_none() {
            first_advance_idx = Some(idx);
        }
        if ep > max_epoch_seen {
            max_epoch_seen = ep;
        }
    }

    let Some(start_idx) = first_advance_idx else {
        return false;
    };
    if max_epoch_seen != current.owner_epoch {
        return false;
    }

    !journal_entries[start_idx..].iter().any(|entry| {
        matches!(
            entry.kind.as_str(),
            "task.handoff"
                | "task.closed"
                | "task.failed"
                | "task.stopped"
                | "task.reopened"
                | "task.started"
        )
    })
}
/// Maximum byte length allowed for `prompt_cache_key`.
pub const MAX_PROMPT_CACHE_KEY_LEN: usize = 64;

/// Default sticky `x-codex-turn-state` TTL (10 minutes).
pub const STICKY_TURN_STATE_DEFAULT_TTL_SECS: u64 = 600;
/// Opt-in 24h sticky `x-codex-turn-state` TTL when `prompt_cache_retention == Some("24h")`.
pub const STICKY_TURN_STATE_RETENTION_24H_TTL_SECS: u64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StickyTurnStateTtlPolicyRow {
    pub is_24h: bool,
    pub ttl_secs: u64,
    pub retention_label: &'static str,
}

// @table:decisions object=StickyTurnStateTtlPolicy module=cache_slot_op
pub const STICKY_TURN_STATE_TTL_POLICY_TABLE: &[StickyTurnStateTtlPolicyRow] = &[
    StickyTurnStateTtlPolicyRow {
        is_24h: true,
        ttl_secs: STICKY_TURN_STATE_RETENTION_24H_TTL_SECS,
        retention_label: "24h",
    },
    StickyTurnStateTtlPolicyRow {
        is_24h: false,
        ttl_secs: STICKY_TURN_STATE_DEFAULT_TTL_SECS,
        retention_label: "default_10m",
    },
];

/// Resolves the sticky `x-codex-turn-state` TTL in milliseconds from provider retention config.
pub fn sticky_turn_state_ttl_ms(prompt_cache_retention: Option<&str>) -> u64 {
    let is_24h = prompt_cache_retention
        .map(str::trim)
        .is_some_and(|s| s == "24h");
    let row = appsdk_table_engine::find_rule(STICKY_TURN_STATE_TTL_POLICY_TABLE, |row| {
        row.is_24h == is_24h
    })
    .expect("STICKY_TURN_STATE_TTL_POLICY_TABLE must be disjoint")
    .expect("STICKY_TURN_STATE_TTL_POLICY_TABLE must be exhaustive");
    row.ttl_secs.saturating_mul(1000)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickyTurnAction {
    Upsert,
    Keep,
    Invalidate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StickyTurnOutcomeInput {
    pub is_2xx: bool,
    pub has_non_empty_header: bool,
    pub is_failover: bool,
    pub has_transport_or_sse_error: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StickyTurnDecisionPolicyRow {
    pub is_failover: Option<bool>,
    pub has_transport_or_sse_error: Option<bool>,
    pub is_2xx: Option<bool>,
    pub has_non_empty_header: Option<bool>,
    pub action: StickyTurnAction,
}

// @table:decisions object=StickyTurnDecisionPolicy module=cache_slot_op
pub const STICKY_TURN_DECISION_POLICY_TABLE: &[StickyTurnDecisionPolicyRow] = &[
    StickyTurnDecisionPolicyRow {
        is_failover: Some(true),
        has_transport_or_sse_error: None,
        is_2xx: None,
        has_non_empty_header: None,
        action: StickyTurnAction::Invalidate,
    },
    StickyTurnDecisionPolicyRow {
        is_failover: Some(false),
        has_transport_or_sse_error: Some(true),
        is_2xx: None,
        has_non_empty_header: None,
        action: StickyTurnAction::Invalidate,
    },
    StickyTurnDecisionPolicyRow {
        is_failover: Some(false),
        has_transport_or_sse_error: Some(false),
        is_2xx: Some(false),
        has_non_empty_header: None,
        action: StickyTurnAction::Invalidate,
    },
    StickyTurnDecisionPolicyRow {
        is_failover: Some(false),
        has_transport_or_sse_error: Some(false),
        is_2xx: Some(true),
        has_non_empty_header: Some(true),
        action: StickyTurnAction::Upsert,
    },
    StickyTurnDecisionPolicyRow {
        is_failover: Some(false),
        has_transport_or_sse_error: Some(false),
        is_2xx: Some(true),
        has_non_empty_header: Some(false),
        action: StickyTurnAction::Keep,
    },
];

impl StickyTurnOutcomeInput {
    fn matches_row(self, row: &StickyTurnDecisionPolicyRow) -> bool {
        row.is_failover.is_none_or(|v| v == self.is_failover)
            && row
                .has_transport_or_sse_error
                .is_none_or(|v| v == self.has_transport_or_sse_error)
            && row.is_2xx.is_none_or(|v| v == self.is_2xx)
            && row
                .has_non_empty_header
                .is_none_or(|v| v == self.has_non_empty_header)
    }
}

/// Evaluates whether to upsert, keep, or invalidate the sticky `x-codex-turn-state`.
pub fn evaluate_sticky_turn_action(input: StickyTurnOutcomeInput) -> StickyTurnAction {
    let matched = appsdk_table_engine::find_rule(STICKY_TURN_DECISION_POLICY_TABLE, |row| {
        input.matches_row(row)
    });
    match matched {
        Ok(Some(row)) => row.action,
        Ok(None) => unreachable!("STICKY_TURN_DECISION_POLICY_TABLE must be exhaustive"),
        Err(err) => panic!("STICKY_TURN_DECISION_POLICY_TABLE must be disjoint: {err}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSlotReleasePolicyRow {
    pub is_closed_stage: Option<bool>,
    pub is_failed_or_stopped: Option<bool>,
    pub should_release: bool,
}

// @table:decisions object=TerminalSlotReleasePolicy module=cache_slot_op
pub const TERMINAL_SLOT_RELEASE_POLICY_TABLE: &[TerminalSlotReleasePolicyRow] = &[
    TerminalSlotReleasePolicyRow {
        is_closed_stage: Some(true),
        is_failed_or_stopped: None,
        should_release: true,
    },
    TerminalSlotReleasePolicyRow {
        is_closed_stage: Some(false),
        is_failed_or_stopped: Some(true),
        should_release: true,
    },
    TerminalSlotReleasePolicyRow {
        is_closed_stage: Some(false),
        is_failed_or_stopped: Some(false),
        should_release: false,
    },
];

/// Returns `true` when a task entering `(stage, status)` must immediately release its cache slot.
pub fn should_release_slot_on_state(stage: Option<TaskStage>, status: TaskStatus) -> bool {
    let is_closed_stage = stage == Some(TaskStage::Closed);
    let is_failed_or_stopped = matches!(status, TaskStatus::Failed | TaskStatus::Stopped);
    appsdk_table_engine::find_rule(TERMINAL_SLOT_RELEASE_POLICY_TABLE, |row| {
        row.is_closed_stage.is_none_or(|v| v == is_closed_stage)
            && row
                .is_failed_or_stopped
                .is_none_or(|v| v == is_failed_or_stopped)
    })
    .expect("TERMINAL_SLOT_RELEASE_POLICY_TABLE must be disjoint")
    .expect("TERMINAL_SLOT_RELEASE_POLICY_TABLE must be exhaustive")
    .should_release
}

fn sanitize_id_segment(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "default".to_string();
    }
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let cleaned = out.trim_matches('-');
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned.to_string()
    }
}

fn sanitize_project_scope(project_scope: &str) -> String {
    let trimmed = project_scope.trim();
    let effective = if trimmed.is_empty() {
        ha_types::DEFAULT_GLOBAL_PROJECT_ID
    } else {
        trimmed
    };
    sanitize_id_segment(effective)
}

/// Builds tree-scoped `conversation_id`: `"ha-conv-<sanitized_root_task_id>"`.
pub fn build_conversation_id(root_task_id: &str) -> String {
    format!("ha-conv-{}", sanitize_id_segment(root_task_id))
}

/// Builds single-task `session_id`: `"ha-task-<sanitized_task_id>"`.
pub fn build_task_session_id(task_id: &str) -> String {
    format!("ha-task-{}", sanitize_id_segment(task_id))
}

/// Builds slot-scoped `prompt_cache_key`: `"ha-slot-<proj>-<role>-s<k>"`,
/// deterministically clamped to `<= 64` chars while preserving `"ha-slot-"`,
/// sanitized `<role>`, and `"-s<k>"`.
pub fn build_slot_prompt_cache_key(project_scope: &str, role_tag: &str, slot_index: usize) -> String {
    let proj = sanitize_project_scope(project_scope);
    let role = sanitize_id_segment(role_tag);
    let prefix = "ha-slot-";
    let suffix = format!("-{role}-s{slot_index}");
    let max_proj = MAX_PROMPT_CACHE_KEY_LEN.saturating_sub(prefix.len() + suffix.len());
    if proj.len() <= max_proj {
        return format!("{prefix}{proj}{suffix}");
    }
    let truncated: String = proj
        .chars()
        .take(max_proj)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    if truncated.is_empty() {
        format!("{prefix}p{suffix}")
    } else {
        format!("{prefix}{truncated}{suffix}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotLease {
    pub task_id: String,
    pub last_active_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotLeaseReceipt {
    pub slot_index: usize,
    pub cache_key: String,
    pub reused_existing: bool,
}

/// In-memory dynamic slot lease pool keyed by `(project_scope, role_tag)`.
#[derive(Debug, Default, Clone)]
pub struct CacheSlotPoolState {
    pools: BTreeMap<(String, String), BTreeMap<usize, SlotLease>>,
    by_task: BTreeMap<String, (String, String, usize)>,
}

impl CacheSlotPoolState {
    /// Acquires the lowest free slot or renews an existing lease owned by `task_id`.
    /// Evicts expired leases (`now_ms - last_active_ms > SLOT_IDLE_TTL_MS`) except `task_id`.
    pub fn acquire_or_renew(
        &mut self,
        task_id: &str,
        project_scope: &str,
        role_tag: &str,
        now_ms: u64,
    ) -> SlotLeaseReceipt {
        let proj = sanitize_project_scope(project_scope);
        let role = sanitize_id_segment(role_tag);
        let pool_key = (proj.clone(), role.clone());

        let existing_same_pool = match self.by_task.get(task_id) {
            Some((old_proj, old_role, old_idx)) if old_proj == &proj && old_role == &role => {
                Some(*old_idx)
            }
            Some(_) => {
                self.release_task(task_id);
                None
            }
            None => None,
        };

        let pool = self.pools.entry(pool_key.clone()).or_default();
        let expired_indices: Vec<usize> = pool
            .iter()
            .filter_map(|(idx, lease)| {
                if lease.task_id != task_id && now_ms.saturating_sub(lease.last_active_ms) > SLOT_IDLE_TTL_MS
                {
                    Some(*idx)
                } else {
                    None
                }
            })
            .collect();
        for idx in expired_indices {
            if let Some(evicted) = pool.remove(&idx) {
                if self
                    .by_task
                    .get(&evicted.task_id)
                    .is_some_and(|(ep, er, ei)| ep == &proj && er == &role && *ei == idx)
                {
                    self.by_task.remove(&evicted.task_id);
                }
            }
        }

        if let Some(slot_index) = existing_same_pool {
            pool.insert(
                slot_index,
                SlotLease {
                    task_id: task_id.to_string(),
                    last_active_ms: now_ms,
                },
            );
            return SlotLeaseReceipt {
                slot_index,
                cache_key: build_slot_prompt_cache_key(&proj, &role, slot_index),
                reused_existing: true,
            };
        }

        let slot_index = (0usize..)
            .find(|idx| !pool.contains_key(idx))
            .unwrap_or(pool.len());
        pool.insert(
            slot_index,
            SlotLease {
                task_id: task_id.to_string(),
                last_active_ms: now_ms,
            },
        );
        self.by_task
            .insert(task_id.to_string(), (proj.clone(), role.clone(), slot_index));
        SlotLeaseReceipt {
            slot_index,
            cache_key: build_slot_prompt_cache_key(&proj, &role, slot_index),
            reused_existing: false,
        }
    }

    /// Immediately releases any slot leased by `task_id`, returning its released `cache_key`.
    pub fn release_task(&mut self, task_id: &str) -> Option<String> {
        let (proj, role, slot_index) = self.by_task.remove(task_id)?;
        let pool_key = (proj.clone(), role.clone());
        if let Some(pool) = self.pools.get_mut(&pool_key) {
            if pool
                .get(&slot_index)
                .is_some_and(|lease| lease.task_id == task_id)
            {
                pool.remove(&slot_index);
            }
            if pool.is_empty() {
                self.pools.remove(&pool_key);
            }
        }
        Some(build_slot_prompt_cache_key(&proj, &role, slot_index))
    }

    /// Returns the currently leased slot index for `task_id`, if any.
    pub fn active_slot_for_task(&self, task_id: &str) -> Option<usize> {
        self.by_task.get(task_id).map(|(_, _, idx)| *idx)
    }
}

fn protocol_sort_key(protocol: ProviderProtocol) -> u8 {
    match protocol {
        ProviderProtocol::Responses => 0,
        ProviderProtocol::CodexResponses => 1,
        ProviderProtocol::Anthropic => 2,
        ProviderProtocol::OpenAiChat => 3,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StickyTurnKey {
    pub endpoint_url: String,
    pub protocol: ProviderProtocol,
    pub model: String,
    pub prompt_cache_key: String,
}

impl StickyTurnKey {
    fn sort_tuple(&self) -> (&str, u8, &str, &str) {
        (
            self.endpoint_url.as_str(),
            protocol_sort_key(self.protocol),
            self.model.as_str(),
            self.prompt_cache_key.as_str(),
        )
    }
}

impl PartialOrd for StickyTurnKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for StickyTurnKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.sort_tuple().cmp(&other.sort_tuple())
    }
}

impl std::hash::Hash for StickyTurnKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.sort_tuple().hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StickyTurnEntry {
    pub turn_state: String,
    pub updated_at_ms: u64,
    pub ttl_ms: u64,
}

/// Persistent in-memory table storing sticky `x-codex-turn-state` values across turns
/// and slot handoffs, keyed by `(endpoint_url, protocol, model, prompt_cache_key)`.
#[derive(Debug, Default, Clone)]
pub struct StickyTurnStateTable {
    entries: BTreeMap<StickyTurnKey, StickyTurnEntry>,
}

impl StickyTurnStateTable {
    /// Returns the sticky `x-codex-turn-state` value if present and within TTL.
    pub fn get(&self, key: &StickyTurnKey, now_ms: u64) -> Option<&str> {
        let entry = self.entries.get(key)?;
        if now_ms.saturating_sub(entry.updated_at_ms) <= entry.ttl_ms {
            Some(entry.turn_state.as_str())
        } else {
            None
        }
    }

    /// Inserts or updates a sticky `x-codex-turn-state` value. Empty strings remove the entry.
    pub fn put(&mut self, key: StickyTurnKey, turn_state: String, ttl_ms: u64, now_ms: u64) {
        let trimmed = turn_state.trim();
        if trimmed.is_empty() {
            self.entries.remove(&key);
            return;
        }
        self.entries.insert(
            key,
            StickyTurnEntry {
                turn_state: trimmed.to_string(),
                updated_at_ms: now_ms,
                ttl_ms,
            },
        );
    }

    /// Removes any sticky `x-codex-turn-state` entry for `key`.
    pub fn invalidate(&mut self, key: &StickyTurnKey) -> Option<String> {
        self.entries.remove(key).map(|entry| entry.turn_state)
    }

    /// Applies a `StickyTurnAction` outcome directly to `key`.
    pub fn apply_action(
        &mut self,
        key: StickyTurnKey,
        action: StickyTurnAction,
        turn_state_update: Option<&str>,
        ttl_ms: u64,
        now_ms: u64,
    ) {
        match action {
            StickyTurnAction::Upsert => {
                if let Some(val) = turn_state_update {
                    self.put(key, val.to_string(), ttl_ms, now_ms);
                }
            }
            StickyTurnAction::Keep => {}
            StickyTurnAction::Invalidate => {
                self.invalidate(&key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_builders_preserve_format_and_clamp_to_64_chars() {
        assert_eq!(build_conversation_id("root_123"), "ha-conv-root_123");
        assert_eq!(build_conversation_id("root/123 "), "ha-conv-root-123");
        assert_eq!(build_task_session_id("t-abc"), "ha-task-t-abc");
        assert_eq!(build_slot_prompt_cache_key("proj1", "worker", 0), "ha-slot-proj1-worker-s0");
        assert_eq!(build_slot_prompt_cache_key("", "explicit", 2), "ha-slot-global-explicit-s2");

        let long_proj = "very-long-project-identifier-that-definitely-exceeds-sixty-four-characters-total";
        let key = build_slot_prompt_cache_key(long_proj, "reviewer", 12);
        assert!(key.len() <= MAX_PROMPT_CACHE_KEY_LEN, "len={} key={key}", key.len());
        assert!(key.starts_with("ha-slot-"), "key={key}");
        assert!(key.ends_with("-reviewer-s12"), "key={key}");
    }

    #[test]
    fn slot_pool_allocates_reuses_recycles_and_evicts_after_ttl() {
        let mut pool = CacheSlotPoolState::default();
        let w1 = pool.acquire_or_renew("w1", "p1", "worker", 1_000);
        assert_eq!(w1.slot_index, 0);
        assert!(!w1.reused_existing);
        assert_eq!(w1.cache_key, "ha-slot-p1-worker-s0");

        let w2 = pool.acquire_or_renew("w2", "p1", "worker", 1_500);
        assert_eq!(w2.slot_index, 1);
        assert!(!w2.reused_existing);
        assert_eq!(w2.cache_key, "ha-slot-p1-worker-s1");

        // Renew within TTL keeps same slot
        let w1_renew = pool.acquire_or_renew("w1", "p1", "worker", 200_000);
        assert_eq!(w1_renew.slot_index, 0);
        assert!(w1_renew.reused_existing);

        // Release w1 lets w3 reuse s0 immediately
        assert_eq!(pool.release_task("w1").as_deref(), Some("ha-slot-p1-worker-s0"));
        let w3 = pool.acquire_or_renew("w3", "p1", "worker", 201_000);
        assert_eq!(w3.slot_index, 0);
        assert!(!w3.reused_existing);

        // After idle > 300s, w2 is evicted when w4 acquires
        let after_ttl = 1_500 + SLOT_IDLE_TTL_MS + 1;
        let w4 = pool.acquire_or_renew("w4", "p1", "worker", after_ttl);
        assert_eq!(w4.slot_index, 1);
        assert_eq!(pool.active_slot_for_task("w2"), None);

        // Switching pool key releases old lease first
        let w3_moved = pool.acquire_or_renew("w3", "p1", "reviewer", after_ttl + 1);
        assert_eq!(w3_moved.slot_index, 0);
        assert_eq!(w3_moved.cache_key, "ha-slot-p1-reviewer-s0");
        let w5 = pool.acquire_or_renew("w5", "p1", "worker", after_ttl + 2);
        assert_eq!(w5.slot_index, 0);
    }

    #[test]
    fn sticky_turn_state_policy_ttl_and_table_transitions() {
        assert_eq!(sticky_turn_state_ttl_ms(None), 600_000);
        assert_eq!(sticky_turn_state_ttl_ms(Some("5m")), 600_000);
        assert_eq!(sticky_turn_state_ttl_ms(Some("24h")), 86_400_000);

        assert_eq!(
            evaluate_sticky_turn_action(StickyTurnOutcomeInput {
                is_2xx: true,
                has_non_empty_header: true,
                is_failover: false,
                has_transport_or_sse_error: false,
            }),
            StickyTurnAction::Upsert
        );
        assert_eq!(
            evaluate_sticky_turn_action(StickyTurnOutcomeInput {
                is_2xx: true,
                has_non_empty_header: false,
                is_failover: false,
                has_transport_or_sse_error: false,
            }),
            StickyTurnAction::Keep
        );
        for input in [
            StickyTurnOutcomeInput {
                is_2xx: false,
                has_non_empty_header: true,
                is_failover: false,
                has_transport_or_sse_error: false,
            },
            StickyTurnOutcomeInput {
                is_2xx: true,
                has_non_empty_header: true,
                is_failover: false,
                has_transport_or_sse_error: true,
            },
            StickyTurnOutcomeInput {
                is_2xx: true,
                has_non_empty_header: true,
                is_failover: true,
                has_transport_or_sse_error: false,
            },
        ] {
            assert_eq!(evaluate_sticky_turn_action(input), StickyTurnAction::Invalidate);
        }

        let mut table = StickyTurnStateTable::default();
        let key = StickyTurnKey {
            endpoint_url: "http://127.0.0.1:5555".into(),
            protocol: ProviderProtocol::CodexResponses,
            model: "gpt-5.4".into(),
            prompt_cache_key: "ha-slot-p1-worker-s0".into(),
        };
        let ttl = sticky_turn_state_ttl_ms(None);
        table.put(key.clone(), "ts-1".into(), ttl, 10_000);
        assert_eq!(table.get(&key, 10_000 + ttl), Some("ts-1"));
        assert_eq!(table.get(&key, 10_000 + ttl + 1), None);

        table.apply_action(key.clone(), StickyTurnAction::Keep, None, ttl, 20_000);
        assert_eq!(table.get(&key, 20_000), Some("ts-1"));

        table.apply_action(key.clone(), StickyTurnAction::Invalidate, None, ttl, 21_000);
        assert_eq!(table.get(&key, 21_000), None);
    }

    #[test]
    fn terminal_slot_release_table_matches_closed_failed_stopped_only() {
        assert!(should_release_slot_on_state(Some(TaskStage::Closed), TaskStatus::Succeeded));
        assert!(should_release_slot_on_state(Some(TaskStage::Executing), TaskStatus::Failed));
        assert!(should_release_slot_on_state(None, TaskStatus::Stopped));
        assert!(!should_release_slot_on_state(Some(TaskStage::Executing), TaskStatus::Waiting));
        assert!(!should_release_slot_on_state(Some(TaskStage::Executing), TaskStatus::Running));
        assert!(!should_release_slot_on_state(Some(TaskStage::ReadyForReview), TaskStatus::Succeeded));
    }

    #[test]
    fn cluster_relay_backoff_and_local_target_rules() {
        assert_eq!(cluster_relay_backoff_ms(1), 30_000);
        assert_eq!(cluster_relay_backoff_ms(2), 60_000);
        assert_eq!(cluster_relay_backoff_ms(3), 120_000);
        assert_eq!(cluster_relay_backoff_ms(4), 300_000);
        assert_eq!(cluster_relay_backoff_ms(10), 300_000);
        assert!(is_local_cluster_relay_target("mac-studio", "mac-studio"));
        assert!(is_local_cluster_relay_target("localhost", "mac-studio"));
        assert!(is_local_cluster_relay_target("  ", "mac-studio"));
        assert!(!is_local_cluster_relay_target("local-node", "mac-studio"));
        assert!(!is_local_cluster_relay_target("coder2", "mac-studio"));
    }

    #[test]
    fn midturn_input_only_epoch_advance_is_strictly_fail_closed() {
        use ha_types::{JournalEntry, TaskSnapshot};
        use serde_json::json;

        let mk_snap = |owner: &str, epoch: u64, status: &str| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": "task-1",
                "title": "t",
                "directive": "d",
                "currentOwner": owner,
                "ownerEpoch": epoch,
                "status": status,
                "createdAt": "2026-12-26T06:00:00Z",
                "updatedAt": "2026-12-26T06:00:00Z",
            }))
            .expect("valid test snapshot")
        };
        let mk_evt = |seq: u64, kind: &str, epoch: Option<u64>| {
            let mut data = BTreeMap::new();
            if let Some(e) = epoch {
                data.insert("ownerEpoch".into(), json!(e));
            }
            JournalEntry {
                seq,
                ts: "2026-12-26T06:05:45Z".into(),
                kind: kind.into(),
                data,
            }
        };

        let expected = mk_snap("proj:explicit", 4, "running");
        let current = mk_snap("proj:explicit", 6, "running");

        // Positive: only task.input advanced 4 -> 5 -> 6 while Running with same owner.
        let ok_log = vec![
            mk_evt(1, "task.started", Some(4)),
            mk_evt(2, "task.input", Some(5)),
            mk_evt(3, "task.input", Some(6)),
        ];
        assert!(is_midturn_input_only_epoch_advance(&expected, &current, &ok_log));

        // Negative: task.handoff advanced epoch.
        let handoff_advance = vec![
            mk_evt(1, "task.started", Some(4)),
            mk_evt(2, "task.handoff", Some(5)),
            mk_evt(3, "task.input", Some(6)),
        ];
        assert!(!is_midturn_input_only_epoch_advance(&expected, &current, &handoff_advance));

        // Negative: intervening task.started / task.closed / task.handoff after advance.
        for bad_kind in ["task.handoff", "task.closed", "task.failed", "task.stopped", "task.reopened", "task.started"] {
            let bad_log = vec![
                mk_evt(1, "task.started", Some(4)),
                mk_evt(2, "task.input", Some(5)),
                mk_evt(3, "task.input", Some(6)),
                mk_evt(4, bad_kind, None),
            ];
            assert!(
                !is_midturn_input_only_epoch_advance(&expected, &current, &bad_log),
                "must reject intervening {bad_kind}"
            );
        }

        // Negative: owner changed or status not Running.
        let other_owner = mk_snap("proj:implicit", 6, "running");
        assert!(!is_midturn_input_only_epoch_advance(&expected, &other_owner, &ok_log));
        let waiting = mk_snap("proj:explicit", 6, "waiting");
        assert!(!is_midturn_input_only_epoch_advance(&expected, &waiting, &ok_log));
    }
}
