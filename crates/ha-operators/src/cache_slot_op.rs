// @chip:circuit-pure
//! Pure table-driven cache slot lease pool, ID layering builders, and persistent
//! sticky `x-codex-turn-state` table. Zero I/O and zero internal hashing.

use ha_types::{ProviderProtocol, TaskStage, TaskStatus};
use pipeline_runtime::operators::mux;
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

const NON_INPUT_DISRUPTIVE_KINDS: &[&str] = &[
    "task.handoff",
    "task.closed",
    "task.failed",
    "task.stopped",
    "task.reopened",
    "task.started",
];

/// Returns `true` iff `current` advanced past `expected.owner_epoch` strictly via
/// mid-turn `task.input` appends while preserving the exact same active running owner
/// (zero intervening ownership handoffs, restarts, or terminal transitions).
pub fn is_midturn_input_only_epoch_advance(
    expected: &ha_types::TaskSnapshot,
    current: &ha_types::TaskSnapshot,
    journal_entries: &[ha_types::JournalEntry],
) -> bool {
    let basic_ok = current.task_id == expected.task_id
        && current.owner_epoch > expected.owner_epoch
        && current.current_owner == expected.current_owner
        && current.status == TaskStatus::Running
        && current.stage != Some(TaskStage::Closed);
    let advanced: Vec<(usize, &str, u64)> = journal_entries
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| {
            entry
                .data
                .get("ownerEpoch")
                .and_then(serde_json::Value::as_u64)
                .filter(|&ep| ep > expected.owner_epoch)
                .map(|ep| (idx, entry.kind.as_str(), ep))
        })
        .collect();
    let start_idx = advanced.first().map(|&(idx, _, _)| idx);
    let max_epoch = advanced.iter().map(|&(_, _, ep)| ep).max().unwrap_or(0);
    let all_inputs = advanced.iter().all(|&(_, kind, _)| kind == "task.input");
    let no_disruption = start_idx.is_some_and(|idx| {
        !journal_entries[idx..]
            .iter()
            .any(|entry| NON_INPUT_DISRUPTIVE_KINDS.contains(&entry.kind.as_str()))
    });
    basic_ok && !advanced.is_empty() && all_inputs && max_epoch == current.owner_epoch && no_disruption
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
    appsdk_table_engine::find_rule(STICKY_TURN_DECISION_POLICY_TABLE, |row| {
        input.matches_row(row)
    })
    .expect("STICKY_TURN_DECISION_POLICY_TABLE must be disjoint")
    .expect("STICKY_TURN_DECISION_POLICY_TABLE must be exhaustive")
    .action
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
    let out: String = raw
        .trim()
        .chars()
        .map(|ch| {
            mux::mux2(
                ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'),
                ch,
                '-',
            )
        })
        .collect();
    let cleaned = out.trim_matches('-');
    mux::mux2_owned(
        cleaned.is_empty(),
        "default".to_string(),
        cleaned.to_string(),
    )
}

fn sanitize_project_scope(project_scope: &str) -> String {
    let trimmed = project_scope.trim();
    let effective = mux::mux2(
        trimmed.is_empty(),
        ha_types::DEFAULT_GLOBAL_PROJECT_ID,
        trimmed,
    );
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
    let truncated: String = proj
        .chars()
        .take(max_proj)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();
    let clamped = mux::mux2_owned(truncated.is_empty(), "p".to_string(), truncated);
    let effective_proj = mux::mux2_owned(proj.len() <= max_proj, proj, clamped);
    format!("{prefix}{effective_proj}{suffix}")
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

        let old_entry = self.by_task.get(task_id).cloned();
        let existing_same_pool = old_entry
            .as_ref()
            .filter(|(old_proj, old_role, _)| old_proj == &proj && old_role == &role)
            .map(|(_, _, old_idx)| *old_idx);
        old_entry
            .filter(|(old_proj, old_role, _)| old_proj != &proj || old_role != &role)
            .into_iter()
            .for_each(|_| {
                let _released = self.release_task(task_id);
            });

        let pool = self.pools.entry(pool_key.clone()).or_default();
        let expired_indices: Vec<usize> = pool
            .iter()
            .filter_map(|(idx, lease)| {
                (lease.task_id != task_id
                    && now_ms.saturating_sub(lease.last_active_ms) > SLOT_IDLE_TTL_MS)
                    .then_some(*idx)
            })
            .collect();
        expired_indices.into_iter().for_each(|idx| {
            pool.remove(&idx)
                .filter(|evicted| {
                    self.by_task
                        .get(&evicted.task_id)
                        .is_some_and(|(ep, er, ei)| ep == &proj && er == &role && *ei == idx)
                })
                .into_iter()
                .for_each(|evicted| {
                    self.by_task.remove(&evicted.task_id);
                });
        });

        let reused_existing = existing_same_pool.is_some();
        let slot_index = existing_same_pool.unwrap_or_else(|| {
            (0usize..)
                .find(|idx| !pool.contains_key(idx))
                .unwrap_or(pool.len())
        });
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
            reused_existing,
        }
    }

    /// Immediately releases any slot leased by `task_id`, returning its released `cache_key`.
    pub fn release_task(&mut self, task_id: &str) -> Option<String> {
        let (proj, role, slot_index) = self.by_task.remove(task_id)?;
        let pool_key = (proj.clone(), role.clone());
        let became_empty = self.pools.get_mut(&pool_key).is_some_and(|pool| {
            pool.get(&slot_index)
                .is_some_and(|lease| lease.task_id == task_id)
                .then(|| pool.remove(&slot_index));
            pool.is_empty()
        });
        became_empty.then(|| self.pools.remove(&pool_key));
        Some(build_slot_prompt_cache_key(&proj, &role, slot_index))
    }

    /// Returns the currently leased slot index for `task_id`, if any.
    pub fn active_slot_for_task(&self, task_id: &str) -> Option<usize> {
        self.by_task.get(task_id).map(|(_, _, idx)| *idx)
    }
}

const PROTOCOL_SORT_KEY_TABLE: &[(ProviderProtocol, u8)] = &[
    (ProviderProtocol::Responses, 0),
    (ProviderProtocol::CodexResponses, 1),
    (ProviderProtocol::Anthropic, 2),
    (ProviderProtocol::OpenAiChat, 3),
];

fn protocol_sort_key(protocol: ProviderProtocol) -> u8 {
    appsdk_table_engine::find_rule(PROTOCOL_SORT_KEY_TABLE, |row| row.0 == protocol)
        .expect("PROTOCOL_SORT_KEY_TABLE must be disjoint")
        .expect("PROTOCOL_SORT_KEY_TABLE must be exhaustive")
        .1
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
        self.entries
            .get(key)
            .filter(|entry| now_ms.saturating_sub(entry.updated_at_ms) <= entry.ttl_ms)
            .map(|entry| entry.turn_state.as_str())
    }

    /// Inserts or updates a sticky `x-codex-turn-state` value. Empty strings remove the entry.
    pub fn put(&mut self, key: StickyTurnKey, turn_state: String, ttl_ms: u64, now_ms: u64) {
        let trimmed = turn_state.trim().to_string();
        (!trimmed.is_empty())
            .then(|| {
                self.entries.insert(
                    key.clone(),
                    StickyTurnEntry {
                        turn_state: trimmed,
                        updated_at_ms: now_ms,
                        ttl_ms,
                    },
                );
            })
            .or_else(|| {
                self.entries.remove(&key);
                Some(())
            });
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
        (action == StickyTurnAction::Invalidate)
            .then(|| {
                let _removed = self.invalidate(&key);
            })
            .or_else(|| {
                (action == StickyTurnAction::Upsert)
                    .then_some(turn_state_update)
                    .flatten()
                    .map(|val| self.put(key, val.to_string(), ttl_ms, now_ms))
            });
    }
}

/// TTL for a warmed shared prefix key before another cold concurrent batch elects a warmup leader.
pub const PREFIX_WARMUP_TTL_MS: u64 = SLOT_IDLE_TTL_MS;
/// Maximum time (ms) a sibling subagent waits on an active warmup leader before proceeding.
pub const PREFIX_WARMUP_LEADER_MAX_WAIT_MS: u64 = 60_000;
/// Default max concurrent in-flight requests for local-deployed model providers when unconfigured.
pub const DEFAULT_LOCAL_PROVIDER_MAX_INFLIGHT: usize = 4;

const LOCAL_MODEL_ENGINE_MARKERS: &[&str] = &[
    "omlx",
    "ollama",
    "vllm",
    "lmstudio",
    "llama.cpp",
    "llamacpp",
    "mlx",
    "sglang",
    "local-image",
    "local-model",
];

const LOCAL_MODEL_INFERENCE_PORTS: &[u16] = &[11434, 1234, 8000, 8080, 10000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixWarmupDisposition {
    ProceedWarm,
    LeadWarmup,
    WaitWarmupLeader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefixWarmupGateInput {
    pub is_first_step: bool,
    pub is_concurrent_subagent: bool,
    pub has_fresh_warm_prefix: bool,
    pub has_active_leader: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefixWarmupGatePolicyRow {
    pub is_first_step: Option<bool>,
    pub is_concurrent_subagent: Option<bool>,
    pub has_fresh_warm_prefix: Option<bool>,
    pub has_active_leader: Option<bool>,
    pub disposition: PrefixWarmupDisposition,
}

// @table:decisions object=PrefixWarmupGate module=cache_slot_op
pub const PREFIX_WARMUP_GATE_TABLE: &[PrefixWarmupGatePolicyRow] = &[
    PrefixWarmupGatePolicyRow {
        is_first_step: Some(false),
        is_concurrent_subagent: None,
        has_fresh_warm_prefix: None,
        has_active_leader: None,
        disposition: PrefixWarmupDisposition::ProceedWarm,
    },
    PrefixWarmupGatePolicyRow {
        is_first_step: Some(true),
        is_concurrent_subagent: Some(false),
        has_fresh_warm_prefix: None,
        has_active_leader: None,
        disposition: PrefixWarmupDisposition::ProceedWarm,
    },
    PrefixWarmupGatePolicyRow {
        is_first_step: Some(true),
        is_concurrent_subagent: Some(true),
        has_fresh_warm_prefix: Some(true),
        has_active_leader: None,
        disposition: PrefixWarmupDisposition::ProceedWarm,
    },
    PrefixWarmupGatePolicyRow {
        is_first_step: Some(true),
        is_concurrent_subagent: Some(true),
        has_fresh_warm_prefix: Some(false),
        has_active_leader: Some(false),
        disposition: PrefixWarmupDisposition::LeadWarmup,
    },
    PrefixWarmupGatePolicyRow {
        is_first_step: Some(true),
        is_concurrent_subagent: Some(true),
        has_fresh_warm_prefix: Some(false),
        has_active_leader: Some(true),
        disposition: PrefixWarmupDisposition::WaitWarmupLeader,
    },
];

/// Evaluates whether a step should proceed immediately, become the cold prefix warmup leader,
/// or wait for the current warmup leader to populate KV cache.
pub fn evaluate_prefix_warmup_gate(input: PrefixWarmupGateInput) -> PrefixWarmupDisposition {
    appsdk_table_engine::find_rule(PREFIX_WARMUP_GATE_TABLE, |row| {
        row.is_first_step.is_none_or(|v| v == input.is_first_step)
            && row
                .is_concurrent_subagent
                .is_none_or(|v| v == input.is_concurrent_subagent)
            && row
                .has_fresh_warm_prefix
                .is_none_or(|v| v == input.has_fresh_warm_prefix)
            && row
                .has_active_leader
                .is_none_or(|v| v == input.has_active_leader)
    })
    .expect("PREFIX_WARMUP_GATE_TABLE must be disjoint")
    .expect("PREFIX_WARMUP_GATE_TABLE must be exhaustive")
    .disposition
}

/// Builds a normalized prefix warmup key shared by concurrent subagents targeting the same
/// `(provider_id, model, project_scope, role_tag)`.
pub fn build_prefix_warmup_key(
    provider_id: &str,
    model: &str,
    project_scope: &str,
    role_tag: &str,
) -> String {
    format!(
        "warm:{}:{}:{}:{}",
        sanitize_id_segment(provider_id),
        sanitize_id_segment(model),
        sanitize_project_scope(project_scope),
        sanitize_id_segment(role_tag),
    )
}

fn contains_local_engine_marker(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    LOCAL_MODEL_ENGINE_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

fn extract_host_and_port(base_url: &str) -> (String, Option<u16>) {
    let trimmed = base_url.trim();
    let without_scheme = trimmed
        .split_once("://")
        .map_or(trimmed, |(_, rest)| rest);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, hp)| hp);
    let bracketed_v6 = host_port
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'));
    bracketed_v6
        .map(|(h, tail)| {
            let port = tail.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
            (h.to_ascii_lowercase(), port)
        })
        .unwrap_or_else(|| {
            host_port
                .rsplit_once(':')
                .and_then(|(h, p)| p.parse::<u16>().ok().map(|port| (h.to_ascii_lowercase(), Some(port))))
                .unwrap_or_else(|| (host_port.to_ascii_lowercase(), None))
        })
}

// @table:protocols object=NonPublicHostLiteralAlias module=cache_slot_op dir=alias protocol=non-public-host-literal
const NON_PUBLIC_HOST_LITERAL_ALIAS_TABLE: &[(&str, bool)] = &[
    ("localhost", true),
    ("127.0.0.1", true),
    ("::1", true),
];

fn is_non_public_host(host: &str) -> bool {
    let trimmed = host.trim();
    let loopback = appsdk_table_engine::find_rule(NON_PUBLIC_HOST_LITERAL_ALIAS_TABLE, |row| {
        row.0 == trimmed
    })
    .expect("NON_PUBLIC_HOST_LITERAL_ALIAS_TABLE aliases must be unique")
    .is_some_and(|row| row.1);
    let octets: Option<[u8; 4]> = trimmed
        .parse::<std::net::Ipv4Addr>()
        .ok()
        .map(|ip| ip.octets());
    let private_v4 = octets.is_some_and(|[a, b, _, _]| {
        a == 10
            || a == 127
            || (a == 192 && b == 168)
            || (a == 172 && (16..=31).contains(&b))
            || (a == 100 && (64..=127).contains(&b))
    });
    loopback || private_v4
}

fn is_concrete_model_name(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("auto")
}

fn catalog_is_exclusively_local(models: &[String]) -> bool {
    let has_concrete = models.iter().any(|m| is_concrete_model_name(m));
    has_concrete
        && models
            .iter()
            .filter(|m| is_concrete_model_name(m))
            .all(|m| contains_local_engine_marker(m))
}

/// Pure classifier identifying local-deployed model providers (never matches multi-model
/// cloud proxies such as `rcc-responses` on `http://127.0.0.1:4444` with `model = "auto"`,
/// even when their synced `models` catalog includes local image entries).
pub fn is_local_deployed_provider(
    provider_id: &str,
    base_url: &str,
    label: &str,
    model: &str,
    models: &[String],
) -> bool {
    let (host, port) = extract_host_and_port(base_url);
    let non_public_or_empty_host = host.is_empty() || is_non_public_host(&host);
    let explicit_marker_hit = contains_local_engine_marker(provider_id)
        || contains_local_engine_marker(label)
        || contains_local_engine_marker(model);
    let catalog_local_hit = !is_concrete_model_name(model)
        && non_public_or_empty_host
        && catalog_is_exclusively_local(models);
    let host_port_hit = is_non_public_host(&host)
        && port.is_some_and(|p| LOCAL_MODEL_INFERENCE_PORTS.contains(&p));
    explicit_marker_hit || catalog_local_hit || host_port_hit
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselineCapKind {
    ExplicitUnlimited,
    ExplicitFixed,
    LocalDefault,
    RemoteUnlimited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderMaxInflightPolicyRow {
    pub has_configured_cap: bool,
    pub configured_is_zero: Option<bool>,
    pub is_local_deployed: Option<bool>,
    pub kind: BaselineCapKind,
}

// @table:decisions object=ProviderEffectiveMaxInflight module=cache_slot_op
pub const PROVIDER_EFFECTIVE_MAX_INFLIGHT_TABLE: &[ProviderMaxInflightPolicyRow] = &[
    ProviderMaxInflightPolicyRow {
        has_configured_cap: true,
        configured_is_zero: Some(true),
        is_local_deployed: None,
        kind: BaselineCapKind::ExplicitUnlimited,
    },
    ProviderMaxInflightPolicyRow {
        has_configured_cap: true,
        configured_is_zero: Some(false),
        is_local_deployed: None,
        kind: BaselineCapKind::ExplicitFixed,
    },
    ProviderMaxInflightPolicyRow {
        has_configured_cap: false,
        configured_is_zero: None,
        is_local_deployed: Some(true),
        kind: BaselineCapKind::LocalDefault,
    },
    ProviderMaxInflightPolicyRow {
        has_configured_cap: false,
        configured_is_zero: None,
        is_local_deployed: Some(false),
        kind: BaselineCapKind::RemoteUnlimited,
    },
];

/// Resolves effective provider `max_in_flight` by combining explicit config, local-deployed
/// baseline (`DEFAULT_LOCAL_PROVIDER_MAX_INFLIGHT = 4`), and AIMD `congestion_cap`.
/// `0` means unlimited.
pub fn resolve_effective_provider_max_inflight(
    configured_cap: Option<usize>,
    is_local_deployed: bool,
    congestion_cap: usize,
) -> usize {
    let has_configured_cap = configured_cap.is_some();
    let configured_is_zero = configured_cap.map(|n| n == 0);
    let kind = appsdk_table_engine::find_rule(PROVIDER_EFFECTIVE_MAX_INFLIGHT_TABLE, |row| {
        row.has_configured_cap == has_configured_cap
            && row
                .configured_is_zero
                .is_none_or(|v| Some(v) == configured_is_zero)
            && row
                .is_local_deployed
                .is_none_or(|v| v == is_local_deployed)
    })
    .expect("PROVIDER_EFFECTIVE_MAX_INFLIGHT_TABLE must be disjoint")
    .expect("PROVIDER_EFFECTIVE_MAX_INFLIGHT_TABLE must be exhaustive")
    .kind;
    let baseline = mux::mux2(
        kind == BaselineCapKind::ExplicitFixed,
        configured_cap.unwrap_or(0),
        mux::mux2(
            kind == BaselineCapKind::LocalDefault,
            DEFAULT_LOCAL_PROVIDER_MAX_INFLIGHT,
            0,
        ),
    );
    let both_bounded = baseline > 0 && congestion_cap > 0;
    mux::mux2(
        both_bounded,
        baseline.min(congestion_cap),
        baseline.max(congestion_cap),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_warmup_gate_table_covers_all_combinations() {
        assert_eq!(
            evaluate_prefix_warmup_gate(PrefixWarmupGateInput {
                is_first_step: false,
                is_concurrent_subagent: true,
                has_fresh_warm_prefix: false,
                has_active_leader: true,
            }),
            PrefixWarmupDisposition::ProceedWarm
        );
        assert_eq!(
            evaluate_prefix_warmup_gate(PrefixWarmupGateInput {
                is_first_step: true,
                is_concurrent_subagent: false,
                has_fresh_warm_prefix: false,
                has_active_leader: true,
            }),
            PrefixWarmupDisposition::ProceedWarm
        );
        assert_eq!(
            evaluate_prefix_warmup_gate(PrefixWarmupGateInput {
                is_first_step: true,
                is_concurrent_subagent: true,
                has_fresh_warm_prefix: true,
                has_active_leader: true,
            }),
            PrefixWarmupDisposition::ProceedWarm
        );
        assert_eq!(
            evaluate_prefix_warmup_gate(PrefixWarmupGateInput {
                is_first_step: true,
                is_concurrent_subagent: true,
                has_fresh_warm_prefix: false,
                has_active_leader: false,
            }),
            PrefixWarmupDisposition::LeadWarmup
        );
        assert_eq!(
            evaluate_prefix_warmup_gate(PrefixWarmupGateInput {
                is_first_step: true,
                is_concurrent_subagent: true,
                has_fresh_warm_prefix: false,
                has_active_leader: true,
            }),
            PrefixWarmupDisposition::WaitWarmupLeader
        );
    }

    #[test]
    fn local_deployed_provider_classifier_and_effective_cap_table() {
        assert!(is_local_deployed_provider(
            "rcc-10000",
            "http://100.66.1.82:10000",
            "RCC 10000 (oMLX Qwen4 35B)",
            "omlx/Qwen4-35B-A3B-oQ8e-mtp",
            &[],
        ));
        assert!(is_local_deployed_provider(
            "local-ollama",
            "http://127.0.0.1:11434",
            "Ollama",
            "qwen3:32b",
            &[],
        ));
        assert!(!is_local_deployed_provider(
            "rcc-responses",
            "http://127.0.0.1:4444",
            "RCC Responses",
            "auto",
            &["gpt-6.2-sol".into()],
        ));
        assert!(!is_local_deployed_provider(
            "openai-official",
            "https://api.openai.com/v1",
            "OpenAI Official",
            "gpt-5.4",
            &[],
        ));
        assert_eq!(resolve_effective_provider_max_inflight(None, true, 0), 4);
        assert_eq!(resolve_effective_provider_max_inflight(None, true, 2), 2);
        assert_eq!(resolve_effective_provider_max_inflight(None, true, 1), 1);
        assert_eq!(resolve_effective_provider_max_inflight(None, true, 8), 4);
        assert_eq!(resolve_effective_provider_max_inflight(Some(2), true, 0), 2);
        assert_eq!(resolve_effective_provider_max_inflight(Some(0), true, 0), 0);
        assert_eq!(resolve_effective_provider_max_inflight(None, false, 0), 0);
        assert_eq!(resolve_effective_provider_max_inflight(None, false, 3), 3);
    }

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
