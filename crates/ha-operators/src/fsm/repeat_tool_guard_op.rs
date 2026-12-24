// @chip:circuit-pure
//! Pure Table-Driven Advisory Repeat-Tool Call Detector (inspired by DSH `repeat-tool-reminder`).
//!
//! Tracks consecutive identical `(operation, canonical_arguments)` calls per turn/agent chain.
//! Emits non-blocking advisory reminders at thresholds `[3, 5, 8]`, keeps excluded bookkeeping
//! tools transparent, and clears the streak after successful wait/status-resetting tools.
//! Zero I/O, zero hand-written `if`/`else`/`match`/`for`/`while`.

use pipeline_runtime::operators::{cmp, logic, mux};
use serde_json::Value;
use std::collections::BTreeMap;

pub const REPEAT_ARG_PREVIEW_MAX_CHARS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatToolClass {
    Exclude,
    RestartAfterSuccess,
    Track,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatToolClassRule {
    pub tool_name: &'static str,
    pub class: RepeatToolClass,
}

/// Ordered classification table for repeat-tool tracking.
/// - `Exclude`: bookkeeping/communication calls that neither increment nor reset the streak.
/// - `RestartAfterSuccess`: waiting/scheduling/escalation calls whose success resets the streak.
/// - `*` -> `Track`: tracked for exact canonical duplicate streaks (including `exec_command`).
// @table:decisions object=RepeatToolClass module=repeat_tool_guard_op
pub const REPEAT_TOOL_CLASS_TABLE: &[RepeatToolClassRule] = &[
    RepeatToolClassRule { tool_name: "todo.write", class: RepeatToolClass::Exclude },
    RepeatToolClassRule { tool_name: "todo_write", class: RepeatToolClass::Exclude },
    RepeatToolClassRule { tool_name: "plan.update", class: RepeatToolClass::Exclude },
    RepeatToolClassRule { tool_name: "swarm.board.post", class: RepeatToolClass::Exclude },
    RepeatToolClassRule { tool_name: "comm.send", class: RepeatToolClass::Exclude },
    RepeatToolClassRule { tool_name: "memory.write", class: RepeatToolClass::Exclude },
    RepeatToolClassRule { tool_name: "wait_agent", class: RepeatToolClass::RestartAfterSuccess },
    RepeatToolClassRule { tool_name: "timer.schedule", class: RepeatToolClass::RestartAfterSuccess },
    RepeatToolClassRule { tool_name: "ask.user", class: RepeatToolClass::RestartAfterSuccess },
    RepeatToolClassRule { tool_name: "ask.agent", class: RepeatToolClass::RestartAfterSuccess },
    RepeatToolClassRule { tool_name: "permission.request", class: RepeatToolClass::RestartAfterSuccess },
    RepeatToolClassRule { tool_name: "swarm.list", class: RepeatToolClass::RestartAfterSuccess },
    RepeatToolClassRule { tool_name: "swarm.read", class: RepeatToolClass::RestartAfterSuccess },
    RepeatToolClassRule { tool_name: "*", class: RepeatToolClass::Track },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatReminderTier {
    None,
    Gentle,
    Detailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatToolThresholdRule {
    pub count: u32,
    pub tier: RepeatReminderTier,
}

// @table:decisions object=RepeatToolThreshold module=repeat_tool_guard_op
pub const REPEAT_TOOL_THRESHOLD_TABLE: &[RepeatToolThresholdRule] = &[
    RepeatToolThresholdRule { count: 3, tier: RepeatReminderTier::Gentle },
    RepeatToolThresholdRule { count: 5, tier: RepeatReminderTier::Detailed },
    RepeatToolThresholdRule { count: 8, tier: RepeatReminderTier::Detailed },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatChainAction {
    Transparent,
    Clear,
    Increment,
    StartNew,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatToolTransitionRule {
    pub class: RepeatToolClass,
    pub call_ok: Option<bool>,
    pub same_key: Option<bool>,
    pub action: RepeatChainAction,
}

// @table:decisions object=RepeatToolTransition module=repeat_tool_guard_op
pub const REPEAT_TOOL_TRANSITION_TABLE: &[RepeatToolTransitionRule] = &[
    RepeatToolTransitionRule {
        class: RepeatToolClass::Exclude,
        call_ok: None,
        same_key: None,
        action: RepeatChainAction::Transparent,
    },
    RepeatToolTransitionRule {
        class: RepeatToolClass::RestartAfterSuccess,
        call_ok: Some(true),
        same_key: None,
        action: RepeatChainAction::Clear,
    },
    RepeatToolTransitionRule {
        class: RepeatToolClass::RestartAfterSuccess,
        call_ok: Some(false),
        same_key: Some(true),
        action: RepeatChainAction::Increment,
    },
    RepeatToolTransitionRule {
        class: RepeatToolClass::RestartAfterSuccess,
        call_ok: Some(false),
        same_key: Some(false),
        action: RepeatChainAction::StartNew,
    },
    RepeatToolTransitionRule {
        class: RepeatToolClass::Track,
        call_ok: None,
        same_key: Some(true),
        action: RepeatChainAction::Increment,
    },
    RepeatToolTransitionRule {
        class: RepeatToolClass::Track,
        call_ok: None,
        same_key: Some(false),
        action: RepeatChainAction::StartNew,
    },
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepeatToolChain {
    pub last_key: Option<String>,
    pub count: u32,
}

impl RepeatToolChain {
    pub fn clear(&mut self) {
        self.last_key = None;
        self.count = 0;
    }
}

/// Deep key-sort of a JSON value so semantically identical objects canonicalize deterministically.
fn sort_json_value(value: &Value) -> Value {
    value
        .as_array()
        .map(|arr| Value::Array(arr.iter().map(sort_json_value).collect()))
        .or_else(|| {
            value.as_object().map(|obj| {
                let sorted: serde_json::Map<String, Value> = obj
                    .iter()
                    .collect::<BTreeMap<_, _>>()
                    .into_iter()
                    .map(|(k, v)| (k.clone(), sort_json_value(v)))
                    .collect();
                Value::Object(sorted)
            })
        })
        .unwrap_or_else(|| value.clone())
}

/// Canonical string serialization of tool arguments (deep key-sorted JSON).
pub fn canonicalize_tool_arguments(args: &BTreeMap<String, Value>) -> String {
    let sorted: BTreeMap<String, Value> = args
        .iter()
        .map(|(k, v)| (k.clone(), sort_json_value(v)))
        .collect();
    serde_json::to_string(&sorted).unwrap_or_else(|_| "{}".to_string())
}

pub fn classify_repeat_tool(tool_name: &str) -> RepeatToolClass {
    let normalized = tool_name.trim();
    appsdk_table_engine::decide(
        &REPEAT_TOOL_CLASS_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| logic::or(cmp::eq(r.tool_name, "*"), cmp::eq(r.tool_name, normalized)),
        |r| Ok(*r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.class)
    .expect("REPEAT_TOOL_CLASS_TABLE has terminal wildcard rule")
}

fn lookup_reminder_tier(count: u32) -> RepeatReminderTier {
    appsdk_table_engine::find_rule(REPEAT_TOOL_THRESHOLD_TABLE, |r| cmp::eq(r.count, count))
        .ok()
        .flatten()
        .map_or(RepeatReminderTier::None, |r| r.tier)
}

fn lookup_transition_action(
    class: RepeatToolClass,
    call_ok: bool,
    same_key: bool,
) -> RepeatChainAction {
    appsdk_table_engine::decide(
        &REPEAT_TOOL_TRANSITION_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| {
            logic::and3(
                cmp::eq(r.class, class),
                r.call_ok.is_none_or(|v| cmp::eq(v, call_ok)),
                r.same_key.is_none_or(|v| cmp::eq(v, same_key)),
            )
        },
        |r| Ok(*r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.action)
    .expect("REPEAT_TOOL_TRANSITION_TABLE covers all combinations")
}

fn preview_arguments(canonical: &str, max_chars: usize) -> String {
    let total = canonical.chars().count();
    mux::mux2_lazy(
        cmp::le(total, max_chars),
        (),
        |_| canonical.to_string(),
        |_| {
            let head: String = canonical.chars().take(max_chars).collect();
            let omitted = total.saturating_sub(max_chars);
            format!("{head}… (+{omitted} more chars)")
        },
    )
}

fn format_reminder(tier: RepeatReminderTier, tool_name: &str, count: u32, canonical_args: &str) -> Option<String> {
    let is_gentle = cmp::eq(tier, RepeatReminderTier::Gentle);
    let is_detailed = cmp::eq(tier, RepeatReminderTier::Detailed);
    mux::mux2_lazy(
        is_gentle,
        (),
        |_| {
            Some(
                "你正在用完全相同的参数重复调用同一工具。请先仔细分析上一次结果：若任务未完成，请更换方法或参数，不要原地重复调用；若在等待异步任务/CI，请用 timer.schedule 或 turn.end 让出执行权。"
                    .to_string(),
            )
        },
        |_| {
            is_detailed.then(|| {
                let preview = preview_arguments(canonical_args, REPEAT_ARG_PREVIEW_MAX_CHARS);
                format!(
                    "检测到重复工具调用：\n- tool: {tool_name}\n- consecutive_calls: {count}\n- arguments: {preview}\n重复调用没有产生新进展。请停止使用完全相同的参数再次调用该工具，检查最新结果并更换方案，或确认证据已足够后收口。"
                )
            })
        },
    )
}

/// Evaluates one completed tool call against the per-turn/agent repeat chain.
/// Returns a non-blocking advisory reminder message when a threshold is hit.
pub fn evaluate_repeat_tool_call(
    chain: &mut RepeatToolChain,
    tool_name: &str,
    canonical_args: &str,
    call_ok: bool,
) -> Option<String> {
    let normalized = tool_name.trim();
    let key = format!("{normalized}\0{canonical_args}");
    let class = classify_repeat_tool(normalized);
    let same_key = chain.last_key.as_deref().is_some_and(|k| cmp::eq(k, key.as_str()));
    let action = lookup_transition_action(class, call_ok, same_key);

    let is_transparent = cmp::eq(action, RepeatChainAction::Transparent);
    let is_clear = cmp::eq(action, RepeatChainAction::Clear);
    let is_increment = cmp::eq(action, RepeatChainAction::Increment);

    mux::mux2_lazy(
        is_transparent,
        (),
        |_| None,
        |_| {
            mux::mux2_lazy(
                is_clear,
                chain,
                |c| {
                    c.clear();
                    None
                },
                |c| {
                    let next_count = mux::mux2(is_increment, c.count.saturating_add(1), 1);
                    c.last_key = Some(key);
                    c.count = next_count;
                    format_reminder(lookup_reminder_tier(next_count), normalized, next_count, canonical_args)
                },
            )
        },
    )
}
