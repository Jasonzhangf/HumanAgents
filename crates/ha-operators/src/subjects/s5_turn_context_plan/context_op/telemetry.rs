use super::*;

/// Role group for per-step ephemeral telemetry and progressive soft nudges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelemetryRoleClass {
    Implicit,
    UserFacing,
    Leaf,
}

struct TelemetryRoleClassRule {
    role: ConsoleAgentRole,
    class: TelemetryRoleClass,
}

// @table:decisions object=TelemetryRoleClassRule module=context_op
const TELEMETRY_ROLE_CLASS_TABLE: &[TelemetryRoleClassRule] = &[
    TelemetryRoleClassRule { role: ConsoleAgentRole::Implicit, class: TelemetryRoleClass::Implicit },
    TelemetryRoleClassRule { role: ConsoleAgentRole::Ceo, class: TelemetryRoleClass::UserFacing },
    TelemetryRoleClassRule { role: ConsoleAgentRole::Explicit, class: TelemetryRoleClass::UserFacing },
    TelemetryRoleClassRule { role: ConsoleAgentRole::Memory, class: TelemetryRoleClass::Leaf },
    TelemetryRoleClassRule { role: ConsoleAgentRole::Patrol, class: TelemetryRoleClass::Leaf },
    TelemetryRoleClassRule { role: ConsoleAgentRole::Auditor, class: TelemetryRoleClass::Leaf },
    TelemetryRoleClassRule { role: ConsoleAgentRole::TechMaster, class: TelemetryRoleClass::Leaf },
];

pub fn telemetry_role_class_from_role(role: ConsoleAgentRole) -> TelemetryRoleClass {
    appsdk_table_engine::find_rule(TELEMETRY_ROLE_CLASS_TABLE, |rule| rule.role == role)
        .expect("TELEMETRY_ROLE_CLASS_TABLE roles must be unique")
        .expect("TELEMETRY_ROLE_CLASS_TABLE covers every console role")
        .class
}

impl TelemetryRoleClass {
    pub fn from_role(role: ConsoleAgentRole, subagent_role: Option<SubagentRole>) -> Self {
        if subagent_role.is_some() {
            return Self::Leaf;
        }
        telemetry_role_class_from_role(role)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TurnTelemetryNudgeRow {
    pub role_class: TelemetryRoleClass,
    pub require_zero_subagents: bool,
    pub min_step: usize,
    pub min_elapsed_secs: u64,
    pub signal_code: &'static str,
    pub soft_hint: &'static str,
}

/// Ordered progressive soft-nudge rules evaluated via `appsdk_table_engine::decide`
/// (highest escalation tier first within each role class).
/// Starts at >= 10 steps / >= 3 min so straightforward inline work runs undisturbed.
// @table:decisions module=context_op object=TurnTelemetryNudge
pub const TURN_TELEMETRY_NUDGE_TABLE: &[TurnTelemetryNudgeRow] = &[
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::Implicit,
        require_zero_subagents: true,
        min_step: 30,
        min_elapsed_secs: 600,
        signal_code: "soft_fanout_check_l3",
        soft_hint: "高优先级提醒：单线串行已超过 30 步或 10 分钟且尚无子 Agent 分担，请优先把剩余独立项拆成并行子任务，避免继续长时间串行消耗。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::Implicit,
        require_zero_subagents: true,
        min_step: 18,
        min_elapsed_secs: 360,
        signal_code: "soft_fanout_check_l2",
        soft_hint: "提醒：本轮已连续执行多步且耗时较长，建议停下来评估拆分并行子任务，或先收敛阶段性进展。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::Implicit,
        require_zero_subagents: true,
        min_step: 10,
        min_elapsed_secs: 180,
        signal_code: "soft_fanout_check_l1",
        soft_hint: "提示：本轮已运行 10 步/3 分钟以上且无并行子 Agent；若剩余工作含多个独立项，可考虑用 swarm.spawn 并行推进。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::UserFacing,
        require_zero_subagents: true,
        min_step: 20,
        min_elapsed_secs: 360,
        signal_code: "soft_handoff_check_l2",
        soft_hint: "提醒：交互会话已连续执行较长时间，建议先向用户同步当前进展，并将剩余重任务移交 implicit 拆分执行。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::UserFacing,
        require_zero_subagents: true,
        min_step: 10,
        min_elapsed_secs: 180,
        signal_code: "soft_handoff_check_l1",
        soft_hint: "提示：已连续执行 10 步/3 分钟以上；若任务比预期复杂，可考虑移交 implicit 并行推进，或先向用户汇报进展。",
    },
    TurnTelemetryNudgeRow {
        role_class: TelemetryRoleClass::Leaf,
        require_zero_subagents: false,
        min_step: 25,
        min_elapsed_secs: 600,
        signal_code: "soft_progress_check_l1",
        soft_hint: "提示：本轮执行已超过 25 步或 10 分钟，注意收敛验证并及时落盘阶段产出或回报阻塞。",
    },
];

#[derive(Debug, Clone, Copy)]
pub struct TurnTelemetrySnapshot<'a> {
    pub turn_count: u64,
    pub step_index: usize,
    pub tool_calls_used: usize,
    pub turn_elapsed_secs: u64,
    pub active_subagents: usize,
    pub role_class: TelemetryRoleClass,
    pub role_label: &'a str,
    pub now_iso: &'a str,
}

pub fn evaluate_turn_telemetry_nudge(
    snap: &TurnTelemetrySnapshot<'_>,
) -> Option<TurnTelemetryNudgeRow> {
    match appsdk_table_engine::decide(
        TURN_TELEMETRY_NUDGE_TABLE,
        appsdk_table_engine::Mode::Ordered,
        |row| {
            row.role_class == snap.role_class
                && (!row.require_zero_subagents || snap.active_subagents == 0)
                && (snap.step_index >= row.min_step
                    || snap.turn_elapsed_secs >= row.min_elapsed_secs)
        },
        |row| Ok(*row),
    ) {
        Ok(matched) => matched.into_iter().next(),
        Err("TABLE_NO_MATCH") => None,
        // The row predicate is infallible, so evaluation errors are unreachable;
        // keep the pure operator total instead of panicking in a model step.
        Err(_) => None,
    }
}

pub(crate) fn format_compact_duration_secs(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h{}m{}s", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else if secs >= 60 {
        format!("{}m{}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// Builds a non-persisted ephemeral tail message (`<turn-telemetry>`) giving the model
/// wall-clock time, turn elapsed duration, step/tool counters, active subagent count,
/// and optional progressive soft nudge without mutating or invalidating the KV-cache prefix.
pub fn build_turn_telemetry_tail_message(snap: &TurnTelemetrySnapshot<'_>) -> ModelMessage {
    let ts = if snap.now_iso.len() >= 19 {
        snap.now_iso[..19].replace('T', " ")
    } else if snap.now_iso.len() >= 16 {
        snap.now_iso[..16].replace('T', " ")
    } else {
        snap.now_iso.to_string()
    };
    let elapsed_txt = format_compact_duration_secs(snap.turn_elapsed_secs);
    let nudge = evaluate_turn_telemetry_nudge(snap);
    let mut content = format!(
        "<turn-telemetry>\nnow={ts} UTC | turn={} | step={} | tool_calls={} | turn_elapsed={elapsed_txt} | active_subagents={} | role={}",
        snap.turn_count, snap.step_index, snap.tool_calls_used, snap.active_subagents, snap.role_label
    );
    if let Some(row) = nudge {
        content.push_str(&format!(" | signal={}\n{}", row.signal_code, row.soft_hint));
    }
    content.push_str("\n</turn-telemetry>");
    ModelMessage {
        role: ha_types::MessageRole::User,
        content,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
    }
}
