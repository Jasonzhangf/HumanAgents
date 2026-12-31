// @chip:circuit-pure
// @evolution:slow-bedrock
//! Pure Table-Driven Advisory Repeat-Tool Call Detector (inspired by DSH `repeat-tool-reminder`).
//!
//! Tracks consecutive identical `(operation, canonical_arguments)` calls per turn/agent chain.
//! Emits non-blocking advisory reminders at thresholds `[3, 5, 8]`, keeps excluded bookkeeping
//! tools transparent, and clears the streak after successful wait/status-resetting tools.
//! Zero I/O, zero hand-written `if`/`else`/`match`/`for`/`while`.

use pipeline_runtime::operators::fsm::TransitionRow;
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

/// Ordered classification table for repeat-tool tracking.
/// - `Exclude`: bookkeeping/communication calls that neither increment nor reset the streak.
/// - `RestartAfterSuccess`: waiting/scheduling/escalation calls whose success resets the streak.
/// - `*` -> `Track`: tracked for exact canonical duplicate streaks (including `exec_command`).
// @table:decisions object=RepeatToolClass module=repeat_tool_guard_op
pub const REPEAT_TOOL_CLASS_TABLE: &[(&'static str, RepeatToolClass)] = &[
    ("todo.write", RepeatToolClass::Exclude),
    ("todo_write", RepeatToolClass::Exclude),
    ("plan.update", RepeatToolClass::Exclude),
    ("swarm.board.post", RepeatToolClass::Exclude),
    ("comm.send", RepeatToolClass::Exclude),
    ("memory.write", RepeatToolClass::Exclude),
    ("wait_agent", RepeatToolClass::RestartAfterSuccess),
    ("timer.schedule", RepeatToolClass::RestartAfterSuccess),
    ("schedule.op", RepeatToolClass::RestartAfterSuccess),
    ("ask.user", RepeatToolClass::RestartAfterSuccess),
    ("ask.agent", RepeatToolClass::RestartAfterSuccess),
    ("permission.request", RepeatToolClass::RestartAfterSuccess),
    ("swarm.list", RepeatToolClass::RestartAfterSuccess),
    ("swarm.read", RepeatToolClass::RestartAfterSuccess),
    ("swarm.op", RepeatToolClass::RestartAfterSuccess),
    ("task.op", RepeatToolClass::RestartAfterSuccess),
    ("*", RepeatToolClass::Track),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatReminderTier {
    None,
    Gentle,
    Detailed,
}

// @table:decisions object=RepeatToolThreshold module=repeat_tool_guard_op
pub const REPEAT_TOOL_THRESHOLD_TABLE: &[(u32, RepeatReminderTier)] = &[
    (3, RepeatReminderTier::Gentle),
    (5, RepeatReminderTier::Detailed),
    (8, RepeatReminderTier::Detailed),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatChainAction {
    Transparent,
    Clear,
    Increment,
    StartNew,
}

// @table:transitions id=repeat-tool.fsm initial=Track
pub const REPEAT_TOOL_TRANSITION_TABLE: &[TransitionRow<RepeatToolClass, (bool, bool), RepeatChainAction>] = &[
    TransitionRow { from: RepeatToolClass::Exclude, on: (false, false), to: RepeatToolClass::Exclude, action: RepeatChainAction::Transparent },
    TransitionRow { from: RepeatToolClass::Exclude, on: (false, true), to: RepeatToolClass::Exclude, action: RepeatChainAction::Transparent },
    TransitionRow { from: RepeatToolClass::Exclude, on: (true, false), to: RepeatToolClass::Exclude, action: RepeatChainAction::Transparent },
    TransitionRow { from: RepeatToolClass::Exclude, on: (true, true), to: RepeatToolClass::Exclude, action: RepeatChainAction::Transparent },
    TransitionRow { from: RepeatToolClass::RestartAfterSuccess, on: (true, false), to: RepeatToolClass::RestartAfterSuccess, action: RepeatChainAction::Clear },
    TransitionRow { from: RepeatToolClass::RestartAfterSuccess, on: (true, true), to: RepeatToolClass::RestartAfterSuccess, action: RepeatChainAction::Clear },
    TransitionRow { from: RepeatToolClass::RestartAfterSuccess, on: (false, true), to: RepeatToolClass::RestartAfterSuccess, action: RepeatChainAction::Increment },
    TransitionRow { from: RepeatToolClass::RestartAfterSuccess, on: (false, false), to: RepeatToolClass::RestartAfterSuccess, action: RepeatChainAction::StartNew },
    TransitionRow { from: RepeatToolClass::Track, on: (false, true), to: RepeatToolClass::Track, action: RepeatChainAction::Increment },
    TransitionRow { from: RepeatToolClass::Track, on: (true, true), to: RepeatToolClass::Track, action: RepeatChainAction::Increment },
    TransitionRow { from: RepeatToolClass::Track, on: (false, false), to: RepeatToolClass::Track, action: RepeatChainAction::StartNew },
    TransitionRow { from: RepeatToolClass::Track, on: (true, false), to: RepeatToolClass::Track, action: RepeatChainAction::StartNew },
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
        |r| logic::or(cmp::eq(r.0, "*"), cmp::eq(r.0, normalized)),
        |r| Ok(*r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.1)
    .expect("REPEAT_TOOL_CLASS_TABLE has terminal wildcard rule")
}

fn lookup_reminder_tier_with_thresholds(
    count: u32,
    gentle_threshold: u32,
    detailed_threshold: u32,
) -> RepeatReminderTier {
    let third_threshold = detailed_threshold.saturating_add(gentle_threshold);
    let table = [
        (gentle_threshold, RepeatReminderTier::Gentle),
        (detailed_threshold, RepeatReminderTier::Detailed),
        (third_threshold, RepeatReminderTier::Detailed),
    ];
    appsdk_table_engine::decide(
        &table.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |r| cmp::eq(r.0, count),
        |r| Ok(*r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map_or(RepeatReminderTier::None, |r| r.1)
}

fn lookup_transition_action(
    class: RepeatToolClass,
    call_ok: bool,
    same_key: bool,
) -> RepeatChainAction {
    appsdk_table_engine::find_rule(REPEAT_TOOL_TRANSITION_TABLE, |r| {
        cmp::eq(r.from, class) && cmp::eq(r.on, (call_ok, same_key))
    })
    .ok()
    .flatten()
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

fn format_reminder_for_role(
    tier: RepeatReminderTier,
    tool_name: &str,
    count: u32,
    canonical_args: &str,
    role: GoalPersistenceRole,
) -> Option<String> {
    let is_gentle = cmp::eq(tier, RepeatReminderTier::Gentle);
    let is_detailed = cmp::eq(tier, RepeatReminderTier::Detailed);
    let persistence = evaluate_goal_persistence_policy(ObstacleClass::SameRouteRepeatedFailure, role).guidance;
    mux::mux2_lazy(
        is_gentle,
        (),
        |_| {
            Some(format!(
                "你正在用完全相同的参数重复调用同一工具。{persistence}（代码检索优先用 `code.op` / `read_file` 批量操作；最多尝试 2~3 条真正不同的技术路径，切勿在同一死路上反复空转；若当前假设已被证伪，可调 `checkpoint.op(action=\"load\", checkpointId=..., reason=..., lessonLearned=...)` 回退推理主干后换新路线推进；若在等待异步任务/CI，请用 `schedule.op(action=\"timer\", ...)` 或 `turn.end` 让出执行权。）"
            ))
        },
        |_| {
            is_detailed.then(|| {
                let preview = preview_arguments(canonical_args, REPEAT_ARG_PREVIEW_MAX_CHARS);
                format!(
                    "检测到重复工具调用：\n- tool: {tool_name}\n- consecutive_calls: {count}\n- arguments: {preview}\n完全相同的调用没有产生新进展。{persistence}请限制在 2~3 条不同技术路径内定位根因：若当前假设已被证伪，请调 `checkpoint.op(action=\"load\", checkpointId=..., reason=..., lessonLearned=...)` 回退主干避免污染后续上下文；仅当命中真实外部/权限/需求边界时，才携带已核验事实向上请求介入。"
                )
            })
        },
    )
}

/// Evaluates one completed tool call against the per-turn/agent repeat chain for a specific
/// `GoalPersistenceRole` using explicit gentle and detailed thresholds.
pub fn evaluate_repeat_tool_call_for_role_with_thresholds(
    chain: &mut RepeatToolChain,
    tool_name: &str,
    canonical_args: &str,
    call_ok: bool,
    gentle_threshold: u32,
    detailed_threshold: u32,
    role: GoalPersistenceRole,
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
                    format_reminder_for_role(
                        lookup_reminder_tier_with_thresholds(
                            next_count,
                            gentle_threshold,
                            detailed_threshold,
                        ),
                        normalized,
                        next_count,
                        canonical_args,
                        role,
                    )
                },
            )
        },
    )
}

/// Evaluates one completed tool call against the per-turn/agent repeat chain using explicit
/// gentle and detailed thresholds (defaults to `GoalPersistenceRole::Worker`).
pub fn evaluate_repeat_tool_call_with_thresholds(
    chain: &mut RepeatToolChain,
    tool_name: &str,
    canonical_args: &str,
    call_ok: bool,
    gentle_threshold: u32,
    detailed_threshold: u32,
) -> Option<String> {
    evaluate_repeat_tool_call_for_role_with_thresholds(
        chain,
        tool_name,
        canonical_args,
        call_ok,
        gentle_threshold,
        detailed_threshold,
        GoalPersistenceRole::Worker,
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
    evaluate_repeat_tool_call_with_thresholds(
        chain,
        tool_name,
        canonical_args,
        call_ok,
        REPEAT_TOOL_THRESHOLD_TABLE[0].0,
        REPEAT_TOOL_THRESHOLD_TABLE[1].0,
    )
}

pub const ROLE_STEP_REMINDER_THRESHOLD: usize = 10;

// @table:decisions object=RoleStepReminderPolicy module=repeat_tool_guard_op
pub const ROLE_STEP_REMINDER_POLICY_TABLE: &[(ha_types::ConsoleAgentRole, usize, &str)] = &[
    (
        ha_types::ConsoleAgentRole::Explicit,
        ROLE_STEP_REMINDER_THRESHOLD,
        "你是前台交互协调者（Explicit）：请把独立的多步排查或工程修改切片并行派发给 worker（2 跳）或 implicit 后台编排，自己专注主目标闭环与协调，不要陷入未要求的旁支细节。",
    ),
    (
        ha_types::ConsoleAgentRole::Implicit,
        ROLE_STEP_REMINDER_THRESHOLD,
        "你是后台 DAG 编排者（Implicit）：请把独立的多步排查或编码切片通过 swarm.spawn 并行扇出推进，保持主干目标不断链，不要陷入未要求的旁支细节。",
    ),
    (
        ha_types::ConsoleAgentRole::Ceo,
        ROLE_STEP_REMINDER_THRESHOLD,
        "你是全局治理总管（CEO）：请把具体项目的排查或改造切片委托给对应项目 explicit 并行推进，自己专注跨项目主目标协调，不要陷入未要求的旁支细节。",
    ),
    (
        ha_types::ConsoleAgentRole::TechMaster,
        ROLE_STEP_REMINDER_THRESHOLD,
        "你是技术大师（TechMaster）：请把独立的多文件修改、编译测试或排查切片通过 swarm.spawn(role=\"worker\") 派发给与你同模型的 worker 并行推进，自己专注根因决策与主目标闭环，不要陷入未要求的旁支细节。",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObstacleClass {
    SidePolishOrUnrequestedDetail,
    SameRouteRepeatedFailure,
    CoreGoalTechnicalObstacle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalPersistenceAction {
    SkipUnrequestedDetail,
    PivotApproachKeepGoal,
    ParallelizeAndKeepGoal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalPersistenceRole {
    Explicit,
    Implicit,
    Ceo,
    TechMaster,
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoalPersistencePolicyRow {
    pub obstacle: ObstacleClass,
    pub role: GoalPersistenceRole,
    pub action: GoalPersistenceAction,
    pub guidance: &'static str,
}

// @table:decisions object=GoalPersistencePolicy module=repeat_tool_guard_op
pub const GOAL_PERSISTENCE_POLICY_TABLE: &[GoalPersistencePolicyRow] = &[
    // SidePolishOrUnrequestedDetail: skip immediately across all roles.
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SidePolishOrUnrequestedDetail, role: GoalPersistenceRole::Explicit,   action: GoalPersistenceAction::SkipUnrequestedDetail,  guidance: "跳过未要求的防御性校验、小概率边角与旁支打磨，专注核心目标交付。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SidePolishOrUnrequestedDetail, role: GoalPersistenceRole::Implicit,   action: GoalPersistenceAction::SkipUnrequestedDetail,  guidance: "跳过未要求的防御性校验、小概率边角与旁支打磨，专注核心目标交付。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SidePolishOrUnrequestedDetail, role: GoalPersistenceRole::Ceo,        action: GoalPersistenceAction::SkipUnrequestedDetail,  guidance: "跳过未要求的防御性校验、小概率边角与旁支打磨，专注核心目标交付。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SidePolishOrUnrequestedDetail, role: GoalPersistenceRole::TechMaster, action: GoalPersistenceAction::SkipUnrequestedDetail,  guidance: "跳过未要求的防御性校验、小概率边角与旁支打磨，专注核心目标交付。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SidePolishOrUnrequestedDetail, role: GoalPersistenceRole::Worker,     action: GoalPersistenceAction::SkipUnrequestedDetail,  guidance: "跳过未要求的防御性校验、小概率边角与旁支打磨，专注核心目标交付。" },
    // SameRouteRepeatedFailure: stop repeating identical call, pivot route while keeping core goal.
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SameRouteRepeatedFailure, role: GoalPersistenceRole::Explicit,   action: GoalPersistenceAction::PivotApproachKeepGoal, guidance: "停止重复相同失败调用，驱动后台定位根因并切换新路径继续推进核心目标。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SameRouteRepeatedFailure, role: GoalPersistenceRole::Implicit,   action: GoalPersistenceAction::PivotApproachKeepGoal, guidance: "停止重复相同失败调用，切换诊断手段、补丁策略或重派干净上下文继续推进核心目标。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SameRouteRepeatedFailure, role: GoalPersistenceRole::Ceo,        action: GoalPersistenceAction::PivotApproachKeepGoal, guidance: "停止重复相同失败调用，切换路由或委托方式继续推进核心目标。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SameRouteRepeatedFailure, role: GoalPersistenceRole::TechMaster, action: GoalPersistenceAction::PivotApproachKeepGoal, guidance: "停止重复相同失败调用，基于根因切换技术路线继续推进核心目标。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::SameRouteRepeatedFailure, role: GoalPersistenceRole::Worker,     action: GoalPersistenceAction::PivotApproachKeepGoal, guidance: "停止重复相同失败调用，核对报错并切换参数、读取来源或实现方式继续完成切片目标。" },
    // CoreGoalTechnicalObstacle: parallelize or pivot routes; zero surrender wording.
    GoalPersistencePolicyRow { obstacle: ObstacleClass::CoreGoalTechnicalObstacle, role: GoalPersistenceRole::Explicit,   action: GoalPersistenceAction::ParallelizeAndKeepGoal, guidance: "保持核心主目标锚定，组织后台多路径并发排查并核验交付，不把未完成清单当作收口。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::CoreGoalTechnicalObstacle, role: GoalPersistenceRole::Implicit,   action: GoalPersistenceAction::ParallelizeAndKeepGoal, guidance: "在本地拆解根因，通过改方案、直修胶水或并行扇出多条替代技术路径攻克核心目标。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::CoreGoalTechnicalObstacle, role: GoalPersistenceRole::Ceo,        action: GoalPersistenceAction::ParallelizeAndKeepGoal, guidance: "保持全局主目标推进，协调资源与替代路径直到真实交付核验完成。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::CoreGoalTechnicalObstacle, role: GoalPersistenceRole::TechMaster, action: GoalPersistenceAction::ParallelizeAndKeepGoal, guidance: "保持核心主目标锚定，并行验证替代技术路径并在根因处修复落地。" },
    GoalPersistencePolicyRow { obstacle: ObstacleClass::CoreGoalTechnicalObstacle, role: GoalPersistenceRole::Worker,     action: GoalPersistenceAction::PivotApproachKeepGoal,  guidance: "遇路径缺失、编译报错或测试失败时，先排查 git 工作树/历史、调用链与报错根因，切换替代技术路径继续完成当前切片。" },
];

// @table:decisions object=GoalPersistenceRoleMap module=repeat_tool_guard_op
pub const GOAL_PERSISTENCE_ROLE_MAP_TABLE: &[(
    Option<ha_types::SubagentRole>,
    Option<ha_types::ConsoleAgentRole>,
    GoalPersistenceRole,
)] = &[
    (Some(ha_types::SubagentRole::TechMaster), None, GoalPersistenceRole::TechMaster),
    (Some(ha_types::SubagentRole::Worker), None, GoalPersistenceRole::Worker),
    (Some(ha_types::SubagentRole::Reviewer), None, GoalPersistenceRole::Worker),
    (Some(ha_types::SubagentRole::Auditor), None, GoalPersistenceRole::Worker),
    (None, Some(ha_types::ConsoleAgentRole::Explicit), GoalPersistenceRole::Explicit),
    (None, Some(ha_types::ConsoleAgentRole::Ceo), GoalPersistenceRole::Ceo),
    (None, Some(ha_types::ConsoleAgentRole::TechMaster), GoalPersistenceRole::TechMaster),
    (None, Some(ha_types::ConsoleAgentRole::Implicit), GoalPersistenceRole::Implicit),
];

pub fn resolve_goal_persistence_role(
    role: ha_types::ConsoleAgentRole,
    subagent_role: Option<ha_types::SubagentRole>,
) -> GoalPersistenceRole {
    appsdk_table_engine::find_rule(GOAL_PERSISTENCE_ROLE_MAP_TABLE, |(sub_rule, console_rule, _)| {
        let sub_ok = sub_rule.map_or(true, |sr| subagent_role == Some(sr));
        let console_ok = console_rule.map_or(true, |cr| subagent_role.is_none() && cmp::eq(role, cr));
        logic::and(sub_ok, console_ok)
    })
    .ok()
    .flatten()
    .map_or(GoalPersistenceRole::Worker, |(_, _, mapped)| *mapped)
}

pub fn evaluate_goal_persistence_policy(
    obstacle: ObstacleClass,
    role: GoalPersistenceRole,
) -> &'static GoalPersistencePolicyRow {
    appsdk_table_engine::find_rule(GOAL_PERSISTENCE_POLICY_TABLE, |r| {
        r.obstacle == obstacle && r.role == role
    })
    .expect("GOAL_PERSISTENCE_POLICY_TABLE must stay unique")
    .expect("total GOAL_PERSISTENCE_POLICY_TABLE")
}

const ROLE_STEP_REMINDER_EXEMPT_TOOLS: &[&str] = &[
    "turn.end",
    "task.close",
    "task.op",
    "swarm.spawn",
    "swarm.send",
    "swarm.stop",
    "swarm.op",
    "schedule.op",
    "user.reply",
    "ask.user",
    "checkpoint.save",
    "checkpoint.op",
];

/// Emits a non-blocking soft responsibility reminder after an orchestrator role exceeds
/// `threshold` steps in a single turn. Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn evaluate_role_step_responsibility_reminder_with_threshold(
    role: ha_types::ConsoleAgentRole,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_agent: bool,
    operation: &str,
    turn_steps_used: usize,
    threshold: usize,
) -> Option<String> {
    let is_explicit_or_ceo = logic::or(
        cmp::eq(role, ha_types::ConsoleAgentRole::Explicit),
        cmp::eq(role, ha_types::ConsoleAgentRole::Ceo),
    );
    let is_interactive_tech_master = logic::and(
        is_explicit_or_ceo,
        subagent_role == Some(ha_types::SubagentRole::TechMaster),
    );
    let eligible = (subagent_role.is_none() || is_interactive_tech_master)
        && !is_design_agent
        && !ROLE_STEP_REMINDER_EXEMPT_TOOLS.contains(&operation);
    let effective_role = mux::mux2(
        is_interactive_tech_master,
        ha_types::ConsoleAgentRole::TechMaster,
        role,
    );
    eligible
        .then(|| {
            appsdk_table_engine::find_rule(ROLE_STEP_REMINDER_POLICY_TABLE, |r| {
                r.0 == effective_role && turn_steps_used > threshold
            })
            .expect("ROLE_STEP_REMINDER_POLICY_TABLE must stay unique")
            .map(|(_, _, guidance)| {
                format!("[职责提醒 · 当前已执行 {turn_steps_used} 步] {guidance}")
            })
        })
        .flatten()
}

/// Emits a non-blocking soft responsibility reminder after an orchestrator role exceeds 10 steps
/// in a single turn. Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn evaluate_role_step_responsibility_reminder(
    role: ha_types::ConsoleAgentRole,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_agent: bool,
    operation: &str,
    turn_steps_used: usize,
) -> Option<String> {
    evaluate_role_step_responsibility_reminder_with_threshold(
        role,
        subagent_role,
        is_design_agent,
        operation,
        turn_steps_used,
        ROLE_STEP_REMINDER_THRESHOLD,
    )
}

/// Formats the canonical execution slot label (`<holder>` or `<holder>/<subagent_role>`).
pub fn format_execution_slot_name(
    holder: &str,
    subagent_role: Option<ha_types::SubagentRole>,
) -> String {
    subagent_role
        .map(|sub| format!("{holder}/{}", format!("{sub:?}").to_ascii_lowercase()))
        .unwrap_or_else(|| holder.to_string())
}

/// Formats live project Swarm worker slot occupancy for the Implicit Orchestrator round footer.
pub fn format_swarm_slot_occupancy_tag(
    active_workers: u64,
    max_parallel_fanout: u64,
    remaining_slots: u64,
) -> String {
    (remaining_slots == 0)
        .then(|| format!("swarm槽位={active_workers}/{max_parallel_fanout}(满槽勿再spawn)"))
        .unwrap_or_else(|| format!("swarm槽位={active_workers}/{max_parallel_fanout}(余{remaining_slots})"))
}

/// Formats total per-project online concurrency (interactive + lead + worker) for the round footer.
pub fn format_project_online_concurrency_tag(
    facts: crate::fsm::ProjectOnlineConcurrencyFacts,
) -> String {
    let total = facts.total_online();
    let max = facts.max_concurrency;
    let available = facts.available_slots();
    let over = facts.over_capacity_by();
    let status = (available == 0)
        .then(|| {
            (over > 0)
                .then(|| format!("超配{over}不强杀,余0勿再spawn"))
                .unwrap_or_else(|| "满槽余0勿再spawn".to_string())
        })
        .unwrap_or_else(|| format!("余{available}"));
    format!(
        "项目在线={total}/{max}(交互{}+编排{}+执行{},{status})",
        facts.interactive_online, facts.lead_online, facts.worker_online
    )
}

pub const LIVE_CHILDREN_DIGEST_MAX_ITEMS: usize = 8;

/// Formats a compact deterministic summary of live child tasks for the Implicit Orchestrator
/// wakeup tail (`(task_id, status_label, short_title)` slices). Returns `None` when empty.
/// Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn format_live_children_digest(children: &[(String, String, String)]) -> Option<String> {
    (!children.is_empty()).then(|| {
        let total = children.len();
        let shown: Vec<String> = children
            .iter()
            .take(LIVE_CHILDREN_DIGEST_MAX_ITEMS)
            .map(|(tid, status, title)| {
                let clipped: String = title.trim().chars().take(48).collect();
                format!("- {tid} [{status}] {clipped}")
            })
            .collect();
        let overflow = total
            .checked_sub(LIVE_CHILDREN_DIGEST_MAX_ITEMS)
            .filter(|&n| n > 0)
            .map(|n| {
                format!(
                    "\n- ... 另有 {n} 个在途子任务（可调用 tool.call(name=\"swarm.list\", arguments={{\"onlySubagents\":true}}) 查看完整清单）"
                )
            })
            .unwrap_or_default();
        format!(
            "<live-children count=\"{total}\">\n{}\n{}{overflow}\n</live-children>",
            "当前在途子任务快照（唤醒时自动注入，避免重复盘点或盲派重复任务）：",
            shown.join("\n"),
        )
    })
}

/// Tracks consecutive pure read-only tool steps by a `SubagentRole::Worker` before its first
/// write/progress action. Prevents 20-30m zero-write exploration loops from starving worker slots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadonlyExplorationState {
    pub consecutive_readonly_steps: u32,
    pub has_any_write: bool,
}

impl ReadonlyExplorationState {
    pub fn clear(&mut self) {
        self.consecutive_readonly_steps = 0;
        self.has_any_write = false;
    }
}

// @table:decisions object=WorkerReadonlyExplorationTier module=repeat_tool_guard_op
pub const WORKER_READONLY_EXPLORATION_THRESHOLD_TABLE: &[(u32, RepeatReminderTier)] = &[
    (10, RepeatReminderTier::Gentle),
    (16, RepeatReminderTier::Detailed),
    (22, RepeatReminderTier::Detailed),
];

const WORKER_PROGRESS_WRITE_OPS: &[&str] = &[
    "write_file",
    "edit_file",
    "file.write",
    "file.edit",
    "fs.op",
    "fs.multi_edit",
    "fs.regex_replace",
    "apply_patch",
    "review.write_report",
    "checkpoint.op",
    "schedule.op",
    "task.op",
    "swarm.op",
    "turn.end",
    "task.close",
];

/// Advisory non-blocking convergence reminder for `SubagentRole::Worker` when running consecutive
/// pure read-only steps with zero writes, using explicit gentle/detailed thresholds.
/// Pure circuit (zero I/O, zero hand-written branches).
pub fn evaluate_worker_readonly_exploration_streak_with_thresholds(
    state: &mut ReadonlyExplorationState,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_agent: bool,
    operation: &str,
    tool_ok: bool,
    gentle_threshold: u32,
    detailed_threshold: u32,
) -> Option<String> {
    let eligible = logic::and(
        subagent_role == Some(ha_types::SubagentRole::Worker),
        logic::not(is_design_agent),
    );
    let is_write_progress = logic::and(tool_ok, WORKER_PROGRESS_WRITE_OPS.contains(&operation));
    let third_threshold =
        detailed_threshold.saturating_add(detailed_threshold.saturating_sub(gentle_threshold));
    let threshold_table = [
        (gentle_threshold, RepeatReminderTier::Gentle),
        (detailed_threshold, RepeatReminderTier::Detailed),
        (third_threshold, RepeatReminderTier::Detailed),
    ];
    eligible
        .then(|| {
            mux::mux2_lazy(
                is_write_progress,
                state,
                |s| {
                    s.has_any_write = true;
                    s.consecutive_readonly_steps = 0;
                    None
                },
                |s| {
                    logic::not(s.has_any_write)
                        .then(|| {
                            let next = s.consecutive_readonly_steps.saturating_add(1);
                            s.consecutive_readonly_steps = next;
                            appsdk_table_engine::decide(
                                &threshold_table.iter().collect::<Vec<_>>(),
                                appsdk_table_engine::Mode::Ordered,
                                |&&(threshold, _)| threshold == next,
                                |r| Ok(*r),
                            )
                            .ok()
                            .and_then(|v| v.into_iter().next())
                            .map(|&(_, tier)| {
                                mux::mux2_lazy(
                                    tier == RepeatReminderTier::Gentle,
                                    next,
                                    |n| {
                                        format!(
                                            "[探索收敛提醒 · 已连续 {n} 步纯只读且零写入] 若已定位关键证据，请收敛到核心目标并进入首个最小改动或产出；若是纯只读核查任务，请聚焦直接回答核心问题，避免发散到未要求细节。"
                                        )
                                    },
                                    |n| {
                                        format!(
                                            "[探索收敛提醒 · 已连续 {n} 步纯只读且零写入] 请核对当前搜索是否仍在推进核心主目标：若已找到根因请立即切换为代码修改或产出；若当前排查路径无进展，请换一种定位手段继续推进，避免发散到未要求的低价值细节。"
                                        )
                                    },
                                )
                            })
                        })
                        .flatten()
                },
            )
        })
        .flatten()
}

/// Advisory non-blocking convergence reminder for `SubagentRole::Worker` when running consecutive
/// pure read-only steps with zero writes. Pure circuit (zero I/O, zero hand-written branches).
pub fn evaluate_worker_readonly_exploration_streak(
    state: &mut ReadonlyExplorationState,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_agent: bool,
    operation: &str,
    tool_ok: bool,
) -> Option<String> {
    evaluate_worker_readonly_exploration_streak_with_thresholds(
        state,
        subagent_role,
        is_design_agent,
        operation,
        tool_ok,
        WORKER_READONLY_EXPLORATION_THRESHOLD_TABLE[0].0,
        WORKER_READONLY_EXPLORATION_THRESHOLD_TABLE[1].0,
    )
}

pub const CONTEXT_WATERMARK_SUGGEST_PERCENT: usize = 45;
pub const CONTEXT_WATERMARK_URGENT_PERCENT: usize = 62;
pub const CONTEXT_WATERMARK_SUGGEST_OFFSET_PERCENT: u8 = 30;
pub const CONTEXT_WATERMARK_URGENT_OFFSET_PERCENT: u8 = 13;
pub const WORKER_PROACTIVE_SAVE_STEP_THRESHOLD: usize = 15;
pub const WORKER_PROACTIVE_SAVE_MIN_PERCENT: usize = 30;
pub const PROACTIVE_LARGE_WINDOW_MIN_TOKENS: usize = 200_000;
pub const PROACTIVE_PACING_GENTLE_TOKENS: usize = 22_000;
pub const PROACTIVE_PACING_STRONG_TOKENS: usize = 38_000;
pub const PROACTIVE_PACING_GENTLE_STEPS: usize = 18;
pub const PROACTIVE_PACING_STRONG_STEPS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProactivePacingRule {
    pub min_large_window_tokens: usize,
    pub min_estimated_tokens: usize,
    pub min_turn_steps: usize,
    pub nudge: &'static str,
}

// @table:decisions object=ProactivePacingWatermark module=repeat_tool_guard_op
pub const PROACTIVE_PACING_WATERMARK_TABLE: &[ProactivePacingRule] = &[
    ProactivePacingRule {
        min_large_window_tokens: PROACTIVE_LARGE_WINDOW_MIN_TOKENS,
        min_estimated_tokens: PROACTIVE_PACING_STRONG_TOKENS,
        min_turn_steps: PROACTIVE_PACING_STRONG_STEPS,
        nudge: "当前上下文已累计较高体量或长步数：无论阶段是否完成，发现问题、阻塞或阶段进展时请立即调 checkpoint.op(action=\"save\", title, summary, detail, verifiedFacts, nextGoal) 保存阶段进度（三段式）并压缩上下文（非交接，自动保留目标、已读写文件索引与最近步），并将独立子阶段用 swarm.spawn(shards=[...]) 并行派发。",
    },
    ProactivePacingRule {
        min_large_window_tokens: PROACTIVE_LARGE_WINDOW_MIN_TOKENS,
        min_estimated_tokens: PROACTIVE_PACING_GENTLE_TOKENS,
        min_turn_steps: PROACTIVE_PACING_GENTLE_STEPS,
        nudge: "当前阶段上下文或步数已达整理水位：阶段结束、中途发现新问题/报错需切入排障前，请立即调 checkpoint.op(action=\"save\", title, summary, detail, verifiedFacts, nextGoal) 保存阶段进度（三段式，非交接，自动保留目标、已读写文件索引与最近步）。",
    },
];

pub const UNSAVED_PROGRESS_COOLDOWN_STEPS: u32 = 4;
pub const UNSAVED_PHASE_SHIFT_MIN_STEPS: u32 = 4;
pub const UNSAVED_PHASE_SHIFT_MIN_READ_CHARS: usize = 12_000;
pub const UNSAVED_HEAVY_READ_MIN_STEPS: u32 = 5;
pub const UNSAVED_HEAVY_READ_MIN_CHARS: usize = 20_000;
pub const UNSAVED_LONG_SPAN_MIN_STEPS: u32 = 12;
pub const UNSAVED_LONG_SPAN_MIN_TOKENS: usize = 20_000;

/// Per-turn/agent tracker for unsaved execution progress since the last checkpoint save/load.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnsavedProgressPacingState {
    pub steps_since_save: u32,
    pub read_chars_since_save: usize,
    pub last_hint_step: u32,
}

impl UnsavedProgressPacingState {
    pub fn clear(&mut self) {
        self.steps_since_save = 0;
        self.read_chars_since_save = 0;
        self.last_hint_step = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedProgressPacingKind {
    PhaseShiftReadToWriteOrSpawn,
    HeavyUnsavedReadVolume,
    LongUnsavedStepSpan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsavedProgressPacingRule {
    pub kind: UnsavedProgressPacingKind,
    pub trigger_tag: &'static str,
    pub requires_phase_shift: bool,
    pub min_steps_since_save: u32,
    pub min_read_chars_since_save: usize,
    pub min_estimated_tokens: usize,
    pub headline: &'static str,
}

// @table:decisions object=UnsavedProgressPacing module=repeat_tool_guard_op
pub const UNSAVED_PROGRESS_PACING_TABLE: &[UnsavedProgressPacingRule] = &[
    UnsavedProgressPacingRule {
        kind: UnsavedProgressPacingKind::PhaseShiftReadToWriteOrSpawn,
        trigger_tag: "phase_shift",
        requires_phase_shift: true,
        min_steps_since_save: UNSAVED_PHASE_SHIFT_MIN_STEPS,
        min_read_chars_since_save: UNSAVED_PHASE_SHIFT_MIN_READ_CHARS,
        min_estimated_tokens: 0,
        headline: "检测到已从多文件/代码读取阶段切换至写入或派发阶段",
    },
    UnsavedProgressPacingRule {
        kind: UnsavedProgressPacingKind::HeavyUnsavedReadVolume,
        trigger_tag: "unsaved_reads",
        requires_phase_shift: false,
        min_steps_since_save: UNSAVED_HEAVY_READ_MIN_STEPS,
        min_read_chars_since_save: UNSAVED_HEAVY_READ_MIN_CHARS,
        min_estimated_tokens: 0,
        headline: "当前阶段已累计较多未存档的文件/检索/命令读取输出",
    },
    UnsavedProgressPacingRule {
        kind: UnsavedProgressPacingKind::LongUnsavedStepSpan,
        trigger_tag: "unsaved_steps",
        requires_phase_shift: false,
        min_steps_since_save: UNSAVED_LONG_SPAN_MIN_STEPS,
        min_read_chars_since_save: 0,
        min_estimated_tokens: UNSAVED_LONG_SPAN_MIN_TOKENS,
        headline: "当前阶段已连续执行多步且尚未保存阶段进度",
    },
];

const UNSAVED_PROGRESS_DIRECT_SAVE_RESET_OPS: &[&str] = &["checkpoint.save", "checkpoint.load"];
const UNSAVED_PROGRESS_CKPT_SAVE_RESET_ACTIONS: &[&str] = &["save", "load", "rollback"];
const UNSAVED_PROGRESS_DIRECT_READ_OPS: &[&str] = &[
    "read_file",
    "file.read",
    "fs.read_batch",
    "code.op",
    "code.search",
    "code.symbols",
    "code.calls",
    "code.value_flow",
    "code.query",
    "exec.op",
    "exec_command",
    "swarm.read",
    "task.inspect",
    "checkpoint.read",
];
const UNSAVED_PROGRESS_FS_READ_ACTIONS: &[&str] = &["read", "read_batch"];
const UNSAVED_PROGRESS_SWARM_READ_ACTIONS: &[&str] = &["read", "board"];
const UNSAVED_PROGRESS_CKPT_READ_ACTIONS: &[&str] = &["read", "trace", "search", "tree"];

const UNSAVED_PROGRESS_DIRECT_PHASE_SHIFT_OPS: &[&str] = &[
    "write_file",
    "edit_file",
    "file.write",
    "file.edit",
    "fs.multi_edit",
    "fs.regex_replace",
    "apply_patch",
    "swarm.spawn",
    "task.create",
];
const UNSAVED_PROGRESS_FS_WRITE_ACTIONS: &[&str] =
    &["write", "edit", "multi_edit", "regex_replace"];
const UNSAVED_PROGRESS_SWARM_SPAWN_ACTIONS: &[&str] = &["spawn"];

fn is_unsaved_progress_reset_call(operation: &str, action: Option<&str>, tool_ok: bool) -> bool {
    let direct = UNSAVED_PROGRESS_DIRECT_SAVE_RESET_OPS.contains(&operation);
    let family = logic::and(
        cmp::eq(operation, "checkpoint.op"),
        action.is_some_and(|a| UNSAVED_PROGRESS_CKPT_SAVE_RESET_ACTIONS.contains(&a)),
    );
    logic::and(tool_ok, logic::or(direct, family))
}

fn is_unsaved_progress_read_call(operation: &str, action: Option<&str>, _tool_ok: bool) -> bool {
    let direct = UNSAVED_PROGRESS_DIRECT_READ_OPS.contains(&operation);
    let fs_read = logic::and(
        cmp::eq(operation, "fs.op"),
        action.is_some_and(|a| UNSAVED_PROGRESS_FS_READ_ACTIONS.contains(&a)),
    );
    let swarm_read = logic::and(
        cmp::eq(operation, "swarm.op"),
        action.is_some_and(|a| UNSAVED_PROGRESS_SWARM_READ_ACTIONS.contains(&a)),
    );
    let ckpt_read = logic::and(
        cmp::eq(operation, "checkpoint.op"),
        action.is_some_and(|a| UNSAVED_PROGRESS_CKPT_READ_ACTIONS.contains(&a)),
    );
    // Count both succeeded and failed read/exec outputs so mid-task error/debug stderr logs
    // are never blind to unsaved-progress pacing.
    logic::or(logic::or(direct, fs_read), logic::or(swarm_read, ckpt_read))
}

fn is_unsaved_progress_phase_shift_call(
    operation: &str,
    action: Option<&str>,
    tool_ok: bool,
) -> bool {
    let direct = UNSAVED_PROGRESS_DIRECT_PHASE_SHIFT_OPS.contains(&operation);
    let fs_write = logic::and(
        cmp::eq(operation, "fs.op"),
        action.is_some_and(|a| UNSAVED_PROGRESS_FS_WRITE_ACTIONS.contains(&a)),
    );
    let swarm_spawn = logic::and(
        cmp::eq(operation, "swarm.op"),
        action.is_some_and(|a| UNSAVED_PROGRESS_SWARM_SPAWN_ACTIONS.contains(&a)),
    );
    logic::and(tool_ok, logic::or(direct, logic::or(fs_write, swarm_spawn)))
}

#[derive(Debug, Clone, Copy)]
pub struct UnsavedProgressPacingInput<'a> {
    pub operation: &'a str,
    pub action: Option<&'a str>,
    pub tool_ok: bool,
    pub output_chars: usize,
    pub can_proactive_save: bool,
    pub estimated_tokens: usize,
}

/// Tracks unsaved tool steps & accumulated read output volume since the last checkpoint save/load,
/// emitting a standalone KV-cache-safe `<checkpoint-pacing-hint>` tag on read-to-write/spawn phase
/// transitions, heavy unsaved read accumulation, or long unsaved step spans.
/// Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn evaluate_unsaved_progress_pacing_hint(
    state: &mut UnsavedProgressPacingState,
    input: UnsavedProgressPacingInput<'_>,
) -> Option<String> {
    let normalized_op = input.operation.trim();
    let normalized_action = input.action.map(str::trim);
    let is_reset = is_unsaved_progress_reset_call(normalized_op, normalized_action, input.tool_ok);
    mux::mux2_lazy(
        is_reset,
        state,
        |s| {
            s.clear();
            None
        },
        |s| {
            let next_steps = s.steps_since_save.saturating_add(1);
            s.steps_since_save = next_steps;
            let is_read =
                is_unsaved_progress_read_call(normalized_op, normalized_action, input.tool_ok);
            let added_chars = mux::mux2(is_read, input.output_chars, 0);
            let next_read_chars = s.read_chars_since_save.saturating_add(added_chars);
            s.read_chars_since_save = next_read_chars;
            let is_phase_shift = is_unsaved_progress_phase_shift_call(
                normalized_op,
                normalized_action,
                input.tool_ok,
            );
            let cooldown_ready = logic::or(
                cmp::eq(s.last_hint_step, 0),
                cmp::ge(
                    next_steps,
                    s.last_hint_step.saturating_add(UNSAVED_PROGRESS_COOLDOWN_STEPS),
                ),
            );
            let eligible = logic::and(input.can_proactive_save, cooldown_ready);
            eligible
                .then(|| {
                    appsdk_table_engine::ordered(UNSAVED_PROGRESS_PACING_TABLE, |rule| {
                        let phase_ok = logic::or(
                            logic::not(rule.requires_phase_shift),
                            is_phase_shift,
                        );
                        let steps_ok = cmp::ge(next_steps, rule.min_steps_since_save);
                        let chars_ok =
                            cmp::ge(next_read_chars, rule.min_read_chars_since_save);
                        let tokens_ok =
                            cmp::ge(input.estimated_tokens, rule.min_estimated_tokens);
                        logic::and(logic::and(phase_ok, steps_ok), logic::and(chars_ok, tokens_ok))
                    })
                    .map(|rule| {
                        s.last_hint_step = next_steps;
                        format!(
                            "<checkpoint-pacing-hint trigger=\"{}\" steps=\"{next_steps}\" read_chars=\"{next_read_chars}\">\n{}（已连续 {next_steps} 步未保存进度，累计输出 {next_read_chars} 字符）。无论是阶段结论已定，还是中途发现新问题/报错准备切入排障或返工，请立即调用 `checkpoint.op(action=\"save\", title=\"<=50字最小概要\", summary=\"150-500字折叠概要\", detail=\"完整原文与证据\", verifiedFacts=[...], nextGoal=\"...\")` 保存阶段进度（三段式）并轻装继续（非跨 Agent 交接，保存后继续当前任务）。\n</checkpoint-pacing-hint>",
                            rule.trigger_tag, rule.headline
                        )
                    })
                })
                .flatten()
        },
    )
}

/// Formats a KV-cache-safe dynamic tail `<checkpoint-pacing-hint>` when a human steering/follow-up
/// arrives after `>= 2` unsaved tool steps since the last checkpoint.
pub fn format_steering_unsaved_progress_pacing_hint(
    unsaved_steps: usize,
    can_proactive_save: bool,
) -> Option<String> {
    let should_emit = logic::and(can_proactive_save, cmp::ge(unsaved_steps, 2));
    should_emit.then(|| {
        format!(
            "<checkpoint-pacing-hint trigger=\"user_steering\" steps=\"{unsaved_steps}\">\n检测到用户新增输入/Steering，且距上次 Checkpoint 已执行 {unsaved_steps} 步未落盘。请先对照 `<task-portfolio-ledger>` 判定本次输入是更新既有 `goal:X` 还是新增 `goal:Y`：若涉及话题切换或阶段进度已落定，请先调用 `checkpoint.op(action=\"save\", title=\"...\", conclusion=\"...\", verifiedFacts=[...], nextGoal=\"...\", goalId=\"goal:...\")` 保存进度，随后在 Checkpoint 之后调用 append-only `task.op(action=\"update_goal\", goalId=\"goal:...\", mode=\"append\", goalStatus=\"active\", goal=\"...\")` 更新任务账本并继续执行（全程保持历史前缀 KV Cache 100% 命中）。\n</checkpoint-pacing-hint>"
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextWatermarkTelemetry {
    pub estimated_tokens: usize,
    pub window_tokens: usize,
    pub auto_rotate_percent: usize,
    pub can_proactive_save: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextWatermarkTier {
    Normal,
    Suggest,
    Urgent,
}

// @table:decisions object=ContextWatermarkPolicy module=repeat_tool_guard_op
pub const CONTEXT_WATERMARK_POLICY_TABLE: &[(ContextWatermarkTier, usize, usize, &str)] = &[
    (
        ContextWatermarkTier::Urgent,
        CONTEXT_WATERMARK_URGENT_PERCENT,
        usize::MAX,
        "上下文接近被动压缩阈值：请尽快调 checkpoint.op(action=\"save\", title, summary, detail, verifiedFacts, nextGoal) 保存三段式进度并主动压缩，避免被动截断。",
    ),
    (
        ContextWatermarkTier::Suggest,
        CONTEXT_WATERMARK_SUGGEST_PERCENT,
        CONTEXT_WATERMARK_URGENT_PERCENT,
        "上下文水位已过半：阶段收口或中途发现新问题切入排障前，请调 checkpoint.op(action=\"save\", title, summary, detail, verifiedFacts, nextGoal) 保存阶段进度（三段式）并主动压缩（保留项目目标与最近几步）。",
    ),
];

pub const WORKER_PROACTIVE_SAVE_STEP_NUDGE: &str =
    "当前长链已累计多步：阶段收口或中途发现新问题切入排障前，请调 checkpoint.op(action=\"save\", title, summary, detail, verifiedFacts, nextGoal) 保存阶段进度（三段式）并主动压缩（保留项目目标与最近几步）。";

fn watermark_used_percent(telemetry: ContextWatermarkTelemetry) -> usize {
    telemetry
        .estimated_tokens
        .saturating_mul(100)
        .checked_div(telemetry.window_tokens)
        .unwrap_or(0)
}

/// Formats live context window utilization for the end-of-round execution footer.
/// Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn format_context_watermark_segment(telemetry: ContextWatermarkTelemetry) -> String {
    let used_pct = watermark_used_percent(telemetry);
    let est_k = telemetry.estimated_tokens / 1000;
    let win_k = telemetry.window_tokens / 1000;
    let auto_pct = telemetry.auto_rotate_percent;
    format!("上下文={used_pct}%({est_k}k/{win_k}k, {auto_pct}%自动压缩)")
}

/// Evaluates whether the end-of-round footer should emit a proactive `checkpoint.op(action="save")`
/// nudge using thresholds computed relative to `telemetry.auto_rotate_percent`.
/// Strictly gated on `telemetry.can_proactive_save` so read-only roles are never prompted
/// to invoke a masked mutating tool. Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn evaluate_proactive_compaction_nudge_with_offsets(
    telemetry: ContextWatermarkTelemetry,
    subagent_role: Option<ha_types::SubagentRole>,
    turn_steps_used: usize,
    suggest_offset_percent: u8,
    urgent_offset_percent: u8,
) -> Option<&'static str> {
    let eligible = logic::and(telemetry.can_proactive_save, cmp::gt(telemetry.window_tokens, 0));
    eligible
        .then(|| {
            let used_pct = watermark_used_percent(telemetry);
            let (suggest_pct, urgent_pct) =
                crate::bedrock_tunables_op::compute_relative_context_watermarks(
                    telemetry.auto_rotate_percent.clamp(20, 98) as u8,
                    suggest_offset_percent,
                    urgent_offset_percent,
                );
            let is_urgent = cmp::ge(used_pct, urgent_pct as usize);
            let is_suggest = cmp::ge(used_pct, suggest_pct as usize);
            let tier_opt = is_urgent
                .then_some(ContextWatermarkTier::Urgent)
                .or_else(|| is_suggest.then_some(ContextWatermarkTier::Suggest));
            tier_opt
                .and_then(|target_tier| {
                    appsdk_table_engine::find_rule(
                        CONTEXT_WATERMARK_POLICY_TABLE,
                        |&(tier, _, _, _)| cmp::eq(tier, target_tier),
                    )
                    .expect("CONTEXT_WATERMARK_POLICY_TABLE must stay unique")
                    .map(|&(_, _, _, nudge)| nudge)
                })
                .or_else(|| {
                    let worker_due = logic::and3(
                        cmp::eq(subagent_role, Some(ha_types::SubagentRole::Worker)),
                        cmp::ge(turn_steps_used, WORKER_PROACTIVE_SAVE_STEP_THRESHOLD),
                        cmp::ge(used_pct, WORKER_PROACTIVE_SAVE_MIN_PERCENT),
                    );
                    worker_due.then_some(WORKER_PROACTIVE_SAVE_STEP_NUDGE)
                })
                .or_else(|| {
                    appsdk_table_engine::ordered(PROACTIVE_PACING_WATERMARK_TABLE, |r| {
                        let by_tokens = logic::and(
                            cmp::ge(telemetry.window_tokens, r.min_large_window_tokens),
                            cmp::ge(telemetry.estimated_tokens, r.min_estimated_tokens),
                        );
                        let by_steps = cmp::ge(turn_steps_used, r.min_turn_steps);
                        logic::or(by_tokens, by_steps)
                    })
                    .map(|r| r.nudge)
                })
        })
        .flatten()
}

/// Evaluates whether the end-of-round footer should emit a proactive `checkpoint.op(action="save")`
/// nudge using the default relative watermark offsets (`30%` / `13%` below auto-rotate).
pub fn evaluate_proactive_compaction_nudge(
    telemetry: ContextWatermarkTelemetry,
    subagent_role: Option<ha_types::SubagentRole>,
    turn_steps_used: usize,
) -> Option<&'static str> {
    evaluate_proactive_compaction_nudge_with_offsets(
        telemetry,
        subagent_role,
        turn_steps_used,
        CONTEXT_WATERMARK_SUGGEST_OFFSET_PERCENT,
        CONTEXT_WATERMARK_URGENT_OFFSET_PERCENT,
    )
}

/// Bundled parameters for formatting the end-of-round execution info footer.
#[derive(Debug, Clone, Copy)]
pub struct ToolRoundFooterParams<'a> {
    pub slot_name: &'a str,
    pub local_rfc3339: &'a str,
    pub utc_rfc3339: &'a str,
    pub role: ha_types::ConsoleAgentRole,
    pub subagent_role: Option<ha_types::SubagentRole>,
    pub is_design_agent: bool,
    pub turn_steps_used: usize,
    pub swarm_slot_tag: Option<&'a str>,
    pub watermark: Option<ContextWatermarkTelemetry>,
    pub suggest_offset_percent: u8,
    pub urgent_offset_percent: u8,
    pub role_step_reminder_threshold: usize,
}

/// Builds the single non-blocking end-of-round execution info footer from `ToolRoundFooterParams`.
/// Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn format_tool_round_execution_footer_from_params(
    params: &ToolRoundFooterParams<'_>,
) -> String {
    let slot_name = params.slot_name;
    let local_rfc3339 = params.local_rfc3339;
    let utc_rfc3339 = params.utc_rfc3339;
    let role = params.role;
    let subagent_role = params.subagent_role;
    let is_design_agent = params.is_design_agent;
    let turn_steps_used = params.turn_steps_used;
    let limit = params.role_step_reminder_threshold;
    let slot_segment = params
        .swarm_slot_tag
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(" | {s}"))
        .unwrap_or_default();
    let watermark_segment = params
        .watermark
        .filter(|w| cmp::gt(w.window_tokens, 0))
        .map(|w| format!(" | {}", format_context_watermark_segment(w)))
        .unwrap_or_default();
    let compact_nudge_suffix = params
        .watermark
        .and_then(|w| {
            evaluate_proactive_compaction_nudge_with_offsets(
                w,
                subagent_role,
                turn_steps_used,
                params.suggest_offset_percent,
                params.urgent_offset_percent,
            )
        })
        .map(|msg| format!(" {msg}"))
        .unwrap_or_default();
    let eligible = subagent_role.is_none() && !is_design_agent;
    let policy = eligible
        .then(|| {
            appsdk_table_engine::find_rule(ROLE_STEP_REMINDER_POLICY_TABLE, |r| r.0 == role)
                .expect("ROLE_STEP_REMINDER_POLICY_TABLE must stay unique")
        })
        .flatten();
    policy
        .map(|&(_, _, guidance)| {
            let under = turn_steps_used < limit;
            let exact = turn_steps_used == limit;
            under
                .then(|| {
                    let remaining = limit.saturating_sub(turn_steps_used);
                    format!(
                        "[执行信息 | slot={slot_name} | 时间={local_rfc3339} (UTC {utc_rfc3339}){slot_segment}{watermark_segment} | 本轮已执行 {turn_steps_used}/{limit} 步，还可原地执行 {remaining} 次，之后应改派]{compact_nudge_suffix}"
                    )
                })
                .or_else(|| {
                    exact.then(|| {
                        format!(
                            "[执行信息 | slot={slot_name} | 时间={local_rfc3339} (UTC {utc_rfc3339}){slot_segment}{watermark_segment} | 本轮已执行 {turn_steps_used}/{limit} 步，原地步数已满，下一步起应改派]{compact_nudge_suffix}"
                        )
                    })
                })
                .unwrap_or_else(|| {
                    let over = turn_steps_used.saturating_sub(limit);
                    format!(
                        "[执行信息 | slot={slot_name} | 时间={local_rfc3339} (UTC {utc_rfc3339}){slot_segment}{watermark_segment} | 本轮已执行 {turn_steps_used}/{limit} 步（已超 {over} 次）] {guidance}{compact_nudge_suffix}"
                    )
                })
        })
        .unwrap_or_else(|| {
            format!(
                "[执行信息 | slot={slot_name} | 时间={local_rfc3339} (UTC {utc_rfc3339}){slot_segment}{watermark_segment} | 本轮已执行 {turn_steps_used} 步]{compact_nudge_suffix}"
            )
        })
}

/// Builds the single non-blocking end-of-round execution info footer using explicit relative
/// context watermark offsets. Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn format_tool_round_execution_footer_with_context_and_offsets(
    slot_name: &str,
    local_rfc3339: &str,
    utc_rfc3339: &str,
    role: ha_types::ConsoleAgentRole,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_agent: bool,
    turn_steps_used: usize,
    swarm_slot_tag: Option<&str>,
    watermark: Option<ContextWatermarkTelemetry>,
    suggest_offset_percent: u8,
    urgent_offset_percent: u8,
) -> String {
    format_tool_round_execution_footer_from_params(&ToolRoundFooterParams {
        slot_name,
        local_rfc3339,
        utc_rfc3339,
        role,
        subagent_role,
        is_design_agent,
        turn_steps_used,
        swarm_slot_tag,
        watermark,
        suggest_offset_percent,
        urgent_offset_percent,
        role_step_reminder_threshold: ROLE_STEP_REMINDER_THRESHOLD,
    })
}

/// Builds the single non-blocking end-of-round execution info footer (slot name, local/UTC time,
/// optional Swarm slot occupancy tag, optional context watermark segment, inline-step countdown
/// or >10-step role reminder, and proactive compaction nudge).
/// Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn format_tool_round_execution_footer_with_context(
    slot_name: &str,
    local_rfc3339: &str,
    utc_rfc3339: &str,
    role: ha_types::ConsoleAgentRole,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_agent: bool,
    turn_steps_used: usize,
    swarm_slot_tag: Option<&str>,
    watermark: Option<ContextWatermarkTelemetry>,
) -> String {
    format_tool_round_execution_footer_with_context_and_offsets(
        slot_name,
        local_rfc3339,
        utc_rfc3339,
        role,
        subagent_role,
        is_design_agent,
        turn_steps_used,
        swarm_slot_tag,
        watermark,
        CONTEXT_WATERMARK_SUGGEST_OFFSET_PERCENT,
        CONTEXT_WATERMARK_URGENT_OFFSET_PERCENT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fs_op_and_v2_ops_clear_worker_readonly_exploration_warning() {
        for op in ["fs.op", "checkpoint.op", "schedule.op", "task.op", "swarm.op"] {
            let mut state = ReadonlyExplorationState::default();
            for _ in 0..9 {
                assert!(evaluate_worker_readonly_exploration_streak(
                    &mut state,
                    Some(ha_types::SubagentRole::Worker),
                    false,
                    "read_file",
                    true,
                )
                .is_none());
            }
            assert!(evaluate_worker_readonly_exploration_streak(
                &mut state,
                Some(ha_types::SubagentRole::Worker),
                false,
                op,
                true,
            )
            .is_none());
            assert!(state.has_any_write, "{op} must mark worker progress write");
            assert_eq!(state.consecutive_readonly_steps, 0);
            for _ in 0..15 {
                assert!(evaluate_worker_readonly_exploration_streak(
                    &mut state,
                    Some(ha_types::SubagentRole::Worker),
                    false,
                    "read_file",
                    true,
                )
                .is_none());
            }
        }
    }

    #[test]
    fn relative_context_watermarks_scale_across_thresholds() {
        let mk = |used_pct: usize, auto_rotate_percent: usize| ContextWatermarkTelemetry {
            estimated_tokens: used_pct * 1_000,
            window_tokens: 100_000,
            auto_rotate_percent,
            can_proactive_save: true,
        };
        let suggest_msg = CONTEXT_WATERMARK_POLICY_TABLE
            .iter()
            .find(|r| r.0 == ContextWatermarkTier::Suggest)
            .map(|r| r.3)
            .unwrap();
        let urgent_msg = CONTEXT_WATERMARK_POLICY_TABLE
            .iter()
            .find(|r| r.0 == ContextWatermarkTier::Urgent)
            .map(|r| r.3)
            .unwrap();

        // auto_rotate = 60 -> (30, 47)
        assert_eq!(evaluate_proactive_compaction_nudge(mk(29, 60), None, 1), None);
        assert_eq!(evaluate_proactive_compaction_nudge(mk(30, 60), None, 1), Some(suggest_msg));
        assert_eq!(evaluate_proactive_compaction_nudge(mk(47, 60), None, 1), Some(urgent_msg));

        // auto_rotate = 75 -> (45, 62)
        assert_eq!(evaluate_proactive_compaction_nudge(mk(44, 75), None, 1), None);
        assert_eq!(evaluate_proactive_compaction_nudge(mk(45, 75), None, 1), Some(suggest_msg));
        assert_eq!(evaluate_proactive_compaction_nudge(mk(62, 75), None, 1), Some(urgent_msg));

        // auto_rotate = 90 -> (60, 77)
        assert_eq!(evaluate_proactive_compaction_nudge(mk(59, 90), None, 1), None);
        assert_eq!(evaluate_proactive_compaction_nudge(mk(60, 90), None, 1), Some(suggest_msg));
        assert_eq!(evaluate_proactive_compaction_nudge(mk(77, 90), None, 1), Some(urgent_msg));
    }
    #[test]
    fn custom_repeat_readonly_and_role_step_thresholds_alter_behavior() {
        let mut chain = RepeatToolChain::default();
        assert!(evaluate_repeat_tool_call_with_thresholds(
            &mut chain, "exec_command", "{}", true, 2, 4
        )
        .is_none());
        let gentle = evaluate_repeat_tool_call_with_thresholds(
            &mut chain, "exec_command", "{}", true, 2, 4,
        )
        .expect("custom gentle threshold 2");
        assert!(gentle.contains("重复调用"));
        assert!(evaluate_repeat_tool_call_with_thresholds(
            &mut chain, "exec_command", "{}", true, 2, 4
        )
        .is_none());
        let detailed = evaluate_repeat_tool_call_with_thresholds(
            &mut chain, "exec_command", "{}", true, 2, 4,
        )
        .expect("custom detailed threshold 4");
        assert!(detailed.contains("consecutive_calls: 4"));

        let mut ro_state = ReadonlyExplorationState::default();
        assert!(evaluate_worker_readonly_exploration_streak_with_thresholds(
            &mut ro_state,
            Some(ha_types::SubagentRole::Worker),
            false,
            "read_file",
            true,
            2,
            4,
        )
        .is_none());
        let ro_gentle = evaluate_worker_readonly_exploration_streak_with_thresholds(
            &mut ro_state,
            Some(ha_types::SubagentRole::Worker),
            false,
            "read_file",
            true,
            2,
            4,
        )
        .expect("custom readonly gentle threshold 2");
        assert!(ro_gentle.contains("已连续 2 步"));
        assert!(evaluate_worker_readonly_exploration_streak_with_thresholds(
            &mut ro_state,
            Some(ha_types::SubagentRole::Worker),
            false,
            "read_file",
            true,
            2,
            4,
        )
        .is_none());
        let ro_detailed = evaluate_worker_readonly_exploration_streak_with_thresholds(
            &mut ro_state,
            Some(ha_types::SubagentRole::Worker),
            false,
            "read_file",
            true,
            2,
            4,
        )
        .expect("custom readonly detailed threshold 4");
        assert!(ro_detailed.contains("已连续 4 步"));

        assert!(evaluate_role_step_responsibility_reminder_with_threshold(
            ha_types::ConsoleAgentRole::Explicit,
            None,
            false,
            "read_file",
            3,
            3,
        )
        .is_none());
        assert!(evaluate_role_step_responsibility_reminder_with_threshold(
            ha_types::ConsoleAgentRole::Explicit,
            None,
            false,
            "read_file",
            4,
            3,
        )
        .is_some());

        let footer = format_tool_round_execution_footer_from_params(&ToolRoundFooterParams {
            slot_name: "p:explicit",
            local_rfc3339: "2026-12-26T10:00:00+08:00",
            utc_rfc3339: "2026-12-26T02:00:00Z",
            role: ha_types::ConsoleAgentRole::Explicit,
            subagent_role: None,
            is_design_agent: false,
            turn_steps_used: 4,
            swarm_slot_tag: None,
            watermark: None,
            suggest_offset_percent: CONTEXT_WATERMARK_SUGGEST_OFFSET_PERCENT,
            urgent_offset_percent: CONTEXT_WATERMARK_URGENT_OFFSET_PERCENT,
            role_step_reminder_threshold: 3,
        });
        assert!(footer.contains("4/3 步（已超 1 次）"));
    }

    #[test]
    fn tech_master_direct_and_interactive_mode_receive_worker_dispatch_reminder() {
        let direct = evaluate_role_step_responsibility_reminder_with_threshold(
            ha_types::ConsoleAgentRole::TechMaster,
            None,
            false,
            "read_file",
            4,
            3,
        )
        .expect("direct TechMaster must receive step reminder");
        assert!(direct.contains("技术大师（TechMaster）"), "{direct}");
        assert!(direct.contains("与你同模型的 worker"), "{direct}");

        let interactive = evaluate_role_step_responsibility_reminder_with_threshold(
            ha_types::ConsoleAgentRole::Explicit,
            Some(ha_types::SubagentRole::TechMaster),
            false,
            "exec_command",
            4,
            3,
        )
        .expect("Explicit in TechMaster mode must receive TechMaster step reminder");
        assert!(interactive.contains("技术大师（TechMaster）"), "{interactive}");

        let ceo_tm = evaluate_role_step_responsibility_reminder_with_threshold(
            ha_types::ConsoleAgentRole::Ceo,
            Some(ha_types::SubagentRole::TechMaster),
            false,
            "exec_command",
            4,
            3,
        )
        .expect("CEO in TechMaster mode must receive TechMaster step reminder");
        assert!(ceo_tm.contains("技术大师（TechMaster）"), "{ceo_tm}");

        assert!(evaluate_role_step_responsibility_reminder_with_threshold(
            ha_types::ConsoleAgentRole::Implicit,
            Some(ha_types::SubagentRole::TechMaster),
            false,
            "exec_command",
            10,
            3,
        )
        .is_none());
        assert!(evaluate_role_step_responsibility_reminder_with_threshold(
            ha_types::ConsoleAgentRole::Implicit,
            Some(ha_types::SubagentRole::Worker),
            false,
            "exec_command",
            10,
            3,
        )
        .is_none());
    }

    #[test]
    fn live_children_digest_overflow_uses_cold_bridge_tool_call() {
        let children: Vec<(String, String, String)> = (0..10)
            .map(|i| {
                (
                    format!("task-child-{i}"),
                    "running".to_string(),
                    format!("Worker shard {i}"),
                )
            })
            .collect();
        let digest = format_live_children_digest(&children).expect("non-empty digest");
        assert!(
            digest.contains(r#"tool.call(name="swarm.list", arguments={"onlySubagents":true})"#),
            "live-children overflow hint must guide authorized cold-bridge tool.call instead of bare unexposed swarm.list: {digest}"
        );
    }
}

/// Builds the single non-blocking end-of-round execution info footer (slot name, local/UTC time,
/// optional Swarm slot occupancy tag, and inline-step countdown or >10-step role reminder).
/// Pure circuit (zero I/O, zero hand-written discrete control flow).
pub fn format_tool_round_execution_footer_with_slots(
    slot_name: &str,
    local_rfc3339: &str,
    utc_rfc3339: &str,
    role: ha_types::ConsoleAgentRole,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_agent: bool,
    turn_steps_used: usize,
    swarm_slot_tag: Option<&str>,
) -> String {
    format_tool_round_execution_footer_with_context(
        slot_name,
        local_rfc3339,
        utc_rfc3339,
        role,
        subagent_role,
        is_design_agent,
        turn_steps_used,
        swarm_slot_tag,
        None,
    )
}

/// Builds the single non-blocking end-of-round execution info footer without Swarm slot occupancy.
pub fn format_tool_round_execution_footer(
    slot_name: &str,
    local_rfc3339: &str,
    utc_rfc3339: &str,
    role: ha_types::ConsoleAgentRole,
    subagent_role: Option<ha_types::SubagentRole>,
    is_design_agent: bool,
    turn_steps_used: usize,
) -> String {
    format_tool_round_execution_footer_with_context(
        slot_name,
        local_rfc3339,
        utc_rfc3339,
        role,
        subagent_role,
        is_design_agent,
        turn_steps_used,
        None,
        None,
    )
}
