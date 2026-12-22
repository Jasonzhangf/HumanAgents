// @chip:circuit-pure
use super::*;

#[derive(Debug, Clone, Copy)]
pub struct DispatchResponseRow {
    pub caller_role: ConsoleAgentRole,
    pub next_action_hint: Option<&'static str>,
}

const EXPLICIT_CEO_NEXT_ACTION_HINT: &str = "已将执行责任移交唯一接收方，下游完成后会自动唤醒并交回结果。如当前无其他立即可处理事项，可直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 让出推理槽位进入礼让待命状态。";

// @table:protocols protocol=task_dispatch_response module=task_dispatch
pub const DISPATCH_RESPONSE_TABLE: &[DispatchResponseRow] = &[
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Explicit,
        next_action_hint: Some(EXPLICIT_CEO_NEXT_ACTION_HINT),
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Ceo,
        next_action_hint: Some(EXPLICIT_CEO_NEXT_ACTION_HINT),
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Implicit,
        next_action_hint: None,
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Memory,
        next_action_hint: None,
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Patrol,
        next_action_hint: None,
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::Auditor,
        next_action_hint: None,
    },
    DispatchResponseRow {
        caller_role: ConsoleAgentRole::TechMaster,
        next_action_hint: None,
    },
];

pub fn dispatch_next_action_hint(caller_role: ConsoleAgentRole) -> Option<&'static str> {
    appsdk_table_engine::find_rule(DISPATCH_RESPONSE_TABLE, |r| r.caller_role == caller_role).expect("unique table rule")
        .and_then(|r| r.next_action_hint)
}
