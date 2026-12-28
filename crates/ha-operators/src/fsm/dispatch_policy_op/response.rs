// @chip:circuit-pure
use super::*;

const EXPLICIT_CEO_NEXT_ACTION_HINT: &str = "已将执行责任移交唯一接收方，下游完成后会自动唤醒并交回结果。如当前无其他立即可处理事项，可直接调用 turn.end(outcome=\"succeeded\", summary=\"...\") 让出推理槽位进入礼让待命状态。";

// @table:protocols protocol=task_dispatch_response module=task_dispatch dir=label
pub const DISPATCH_RESPONSE_TABLE: &[(ConsoleAgentRole, Option<&'static str>)] = &[
    (ConsoleAgentRole::Explicit, Some(EXPLICIT_CEO_NEXT_ACTION_HINT)),
    (ConsoleAgentRole::Ceo, Some(EXPLICIT_CEO_NEXT_ACTION_HINT)),
    (ConsoleAgentRole::Implicit, None),
    (ConsoleAgentRole::Memory, None),
    (ConsoleAgentRole::Patrol, None),
    (ConsoleAgentRole::Auditor, None),
    (ConsoleAgentRole::TechMaster, None),
];

pub fn dispatch_next_action_hint(caller_role: ConsoleAgentRole) -> Option<&'static str> {
    appsdk_table_engine::find_rule(DISPATCH_RESPONSE_TABLE, |r| r.0 == caller_role).expect("unique table rule")
        .and_then(|r| r.1)
}
