//! Single Authoritative Cross-Object Lifecycle Coupling Table (`Bug <-> Ticket <-> Task <-> Board`).
//!
//! Individual object FSMs (`BugFSM`, `TicketFSM`, `TaskFSM`, `BoardLane`) govern single-object
//! transitions. THIS table governs every cross-object coupling invariant so runtime guards,
//! backend auto-close, and API diagnostics share ONE zero-IO source of truth:
//! 1. `OBJECT_RELATION_TABLE` — ownership, cardinality, and unidirectional cascade direction.
//! 2. `CROSS_OBJECT_EXIT_TABLE` — exhaustive conservation rules for `task.close(preserveTicket)`,
//!    `turn.end`, `bug.close`, and `backend_dispatch` auto-close.
//!
//! Never patch individual exit/close handlers with ad-hoc `if` branches: update the table row here.

use super::approval_policy_op::{lookup_approval_policy, ApprovalRouteTarget, ApprovalTrigger};
use ha_types::ConsoleAgentRole;
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRelationRule {
    pub from_object: &'static str,
    pub relation: &'static str,
    pub to_object: &'static str,
    pub cardinality: &'static str,
    pub cascade_direction: &'static str,
    pub invariant: &'static str,
}

/// @table:relations module=cross_object_lifecycle
pub const OBJECT_RELATION_TABLE: &[ObjectRelationRule] = &[
    ObjectRelationRule {
        from_object: "Bug",
        relation: "spawns",
        to_object: "Ticket",
        cardinality: "1 -> 0..N",
        cascade_direction: "Ticket -> Bug (reconcile)",
        invariant: "复杂工程任务（debug/dev/work/coding）以 Bug/Feature 为审计起点；存在活跃 Ticket 时禁止直接关闭 Bug",
    },
    ObjectRelationRule {
        from_object: "Ticket",
        relation: "carried_by",
        to_object: "Task",
        cardinality: "1 -> 0..N",
        cascade_direction: "Task -> Ticket (reconcile) & Ticket -> Task (exit conservation)",
        invariant: "在办 Ticket 必须始终有明确执行权承接方；顶层持票人无在途委派时严禁静默 turn.end 或 preserveTicket 自闭",
    },
    ObjectRelationRule {
        from_object: "Task",
        relation: "projects_to",
        to_object: "BoardLane",
        cardinality: "N -> 1",
        cascade_direction: "Task -> Board (read-only)",
        invariant: "Board 仅消费 TaskFSM 纯查表投影，永不直接写状态",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossObjectExitAction {
    TaskClosePreserveTicket,
    TurnEndSucceeded,
    BugCloseOrResolve,
    BackendAutoClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossObjectVerdict {
    Allow,
    Deny,
    ReturnToCreator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreserveTicketCloseFacts {
    pub is_self_top_level: bool,
    pub has_active_ticket: bool,
    pub has_inflight_delegations: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreserveTicketRule {
    pub is_self_top_level: Option<bool>,
    pub has_active_ticket: Option<bool>,
    pub has_inflight_delegations: Option<bool>,
    pub verdict: CrossObjectVerdict,
    pub reason: &'static str,
}

/// @table:decisions object=CrossObjectExit module=cross_object_lifecycle
/// Exhaustive decision table for `task.close(preserveTicket=true)`.
/// Closes the exact loophole where a top-level Explicit/CEO session self-closed with
/// `preserveTicket=true` while leaving an open Ticket orphaned with zero active executors.
pub const PRESERVE_TICKET_CLOSE_TABLE: &[PreserveTicketRule] = &[
    PreserveTicketRule {
        is_self_top_level: None,
        has_active_ticket: Some(false),
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Deny,
        reason: "[CrossObjectTable 拒绝] task.close(preserveTicket=true) 要求当前存在未结案的活跃 Ticket；当前没有任何活跃 Ticket 承接，禁止把工作静默关进黑洞。请先通过 ticket.create 建立承接票并派发后续执行，或确认全部交付后去掉 preserveTicket 正式结案。",
    },
    PreserveTicketRule {
        is_self_top_level: Some(true),
        has_active_ticket: Some(true),
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Deny,
        reason: "[CrossObjectTable 执行权守恒拒绝] 你是顶层持票主会话，名下仍有未结案 Ticket 且当前没有任何在途子任务或接棒执行者，严禁调用 task.close(preserveTicket=true) 空手停机！请直接推进：1) 若缺项目路径权限，先调用 policy.manage(action=\"add_allowed_path\", scope=\"project\", path=\"...\") 放行；2) 调用 task.create(ticketId=\"...\", ...) 派发新执行者（严禁干等已关闭的历史子任务）；3) 仅在真实外部物理阻塞时调用 ask.user 请示用户。",
    },
    PreserveTicketRule {
        is_self_top_level: Some(true),
        has_active_ticket: Some(true),
        has_inflight_delegations: Some(true),
        verdict: CrossObjectVerdict::Deny,
        reason: "[CrossObjectTable 拒绝] 顶层主会话名下仍有在途委派时，应调用 turn.end(outcome=\"succeeded\") 让出等待回调，不得调用 task.close(preserveTicket=true) 关闭自身主会话（preserveTicket=true 仅用于关闭过程子任务或历史失败尝试以重派新执行者）。",
    },
    PreserveTicketRule {
        is_self_top_level: Some(false),
        has_active_ticket: Some(true),
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        reason: "允许关闭子任务或过程尝试并保留业务 Ticket，以便立即重派新执行者",
    },
];

fn matches_opt(rule: Option<bool>, actual: bool) -> bool {
    rule.map_or(true, |expected| expected == actual)
}

/// Evaluates `task.close(preserveTicket=true)` strictly from `PRESERVE_TICKET_CLOSE_TABLE` (Fail-Closed).
pub fn evaluate_preserve_ticket_close_table(
    facts: PreserveTicketCloseFacts,
) -> Result<(), String> {
    let Some(rule) = PRESERVE_TICKET_CLOSE_TABLE.iter().find(|r| {
        matches_opt(r.is_self_top_level, facts.is_self_top_level)
            && matches_opt(r.has_active_ticket, facts.has_active_ticket)
            && matches_opt(r.has_inflight_delegations, facts.has_inflight_delegations)
    }) else {
        return Err(format!(
            "[CrossObjectTable Fail-Closed] 未覆盖的 preserveTicket 关闭组合：{facts:?}"
        ));
    };
    match rule.verdict {
        CrossObjectVerdict::Allow => Ok(()),
        CrossObjectVerdict::Deny | CrossObjectVerdict::ReturnToCreator => {
            Err(rule.reason.to_string())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendAutoCloseFacts {
    pub role: ConsoleAgentRole,
    pub has_parent_task: bool,
}

/// Table-driven decision for `backend_dispatch` auto-close vs `return_ownership_to_creator`.
/// Driven directly by `APPROVAL_AUTHORITY_TABLE` (`ApprovalTrigger::TaskCloseSelfOrChild`) so
/// read-only/background roles (`Auditor`, `Memory`, `Patrol`) never trigger `TASK_CLOSE_FORBIDDEN`.
pub fn evaluate_backend_auto_close_table(facts: BackendAutoCloseFacts) -> CrossObjectVerdict {
    if facts.has_parent_task || facts.role == ConsoleAgentRole::Implicit {
        return CrossObjectVerdict::ReturnToCreator;
    }
    let can_self_close = lookup_approval_policy(facts.role, ApprovalTrigger::TaskCloseSelfOrChild)
        .is_some_and(|r| r.route == ApprovalRouteTarget::SelfDecideNoApproval);
    if can_self_close {
        CrossObjectVerdict::Allow
    } else {
        CrossObjectVerdict::ReturnToCreator
    }
}

/// Exports the full Cross-Object Lifecycle Coupling Table + Mermaid ER diagram for live API audit.
pub fn export_cross_object_coupling_table_json() -> Value {
    let preserve_rows: Vec<Value> = PRESERVE_TICKET_CLOSE_TABLE
        .iter()
        .map(|r| {
            json!({
                "action": CrossObjectExitAction::TaskClosePreserveTicket,
                "isSelfTopLevel": r.is_self_top_level,
                "hasActiveTicket": r.has_active_ticket,
                "hasInflightDelegations": r.has_inflight_delegations,
                "verdict": r.verdict,
                "reason": r.reason,
            })
        })
        .collect();
    let backend_close_rows: Vec<Value> = [
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
        ConsoleAgentRole::Auditor,
    ]
    .into_iter()
    .map(|role| {
        json!({
            "action": CrossObjectExitAction::BackendAutoClose,
            "role": role,
            "topLevelVerdict": evaluate_backend_auto_close_table(BackendAutoCloseFacts { role, has_parent_task: false }),
            "childTaskVerdict": evaluate_backend_auto_close_table(BackendAutoCloseFacts { role, has_parent_task: true }),
        })
    })
    .collect();
    let mermaid = "flowchart TD\n  Bug[\"Bug / Feature 档案\"] -->|\"1 -> 0..N 拆解承接\"| Ticket[\"Ticket 协作工单\"]\n  Ticket -->|\"1 -> 0..N 派发执行\"| Task[\"Task 执行实例\"]\n  Task -->|\"N -> 1 纯查表投影\"| Board[\"Board 泳道视图（只读）\"]\n  Task -->|\"单向收敛 reconcile\"| Ticket\n  Ticket -->|\"无活跃票才可结案\"| Bug\n  Ticket -->|\"退出执行权守恒\"| Task\n";
    json!({
        "ok": true,
        "relations": OBJECT_RELATION_TABLE,
        "preserveTicketCloseRules": preserve_rows,
        "backendAutoCloseRules": backend_close_rows,
        "mermaid": mermaid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_ticket_close_table_covers_all_eight_boolean_combinations_fail_closed() {
        for is_self_top_level in [false, true] {
            for has_active_ticket in [false, true] {
                for has_inflight_delegations in [false, true] {
                    let facts = PreserveTicketCloseFacts {
                        is_self_top_level,
                        has_active_ticket,
                        has_inflight_delegations,
                    };
                    let res = evaluate_preserve_ticket_close_table(facts);
                    let expected_allow = !is_self_top_level && has_active_ticket;
                    assert_eq!(
                        res.is_ok(),
                        expected_allow,
                        "unexpected verdict for {facts:?}: {res:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn backend_auto_close_table_routes_auditor_memory_patrol_and_implicit_to_creator() {
        assert_eq!(
            evaluate_backend_auto_close_table(BackendAutoCloseFacts {
                role: ConsoleAgentRole::Ceo,
                has_parent_task: false,
            }),
            CrossObjectVerdict::Allow
        );
        assert_eq!(
            evaluate_backend_auto_close_table(BackendAutoCloseFacts {
                role: ConsoleAgentRole::Explicit,
                has_parent_task: false,
            }),
            CrossObjectVerdict::Allow
        );
        for non_self_close in [
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Auditor,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Patrol,
        ] {
            assert_eq!(
                evaluate_backend_auto_close_table(BackendAutoCloseFacts {
                    role: non_self_close,
                    has_parent_task: false,
                }),
                CrossObjectVerdict::ReturnToCreator,
                "role {non_self_close:?} must return ownership to creator instead of TASK_CLOSE_FORBIDDEN"
            );
        }
    }
}
