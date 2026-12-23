// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 5. S6ApprovalResolutionPlanChip:
//    ValidateApprovalDecisionAndFsm -> AdjudicateApprovalDisposition -> SynthesizeApprovalExecutionPlan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecisionVerb {
    Approve,
    Reject,
    Escalate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalDecisionVerbRule {
    pub wire_decision: &'static str,
    pub verb: ApprovalDecisionVerb,
    pub fsm_op: TaskOp,
}

// @table:decisions module=s6_escalation_intake object=ApprovalDecisionVerb
pub const APPROVAL_DECISION_VERB_TABLE: &[ApprovalDecisionVerbRule] = &[
    ApprovalDecisionVerbRule {
        wire_decision: "approve",
        verb: ApprovalDecisionVerb::Approve,
        fsm_op: TaskOp::ApproveApproval,
    },
    ApprovalDecisionVerbRule {
        wire_decision: "approved",
        verb: ApprovalDecisionVerb::Approve,
        fsm_op: TaskOp::ApproveApproval,
    },
    ApprovalDecisionVerbRule {
        wire_decision: "reject",
        verb: ApprovalDecisionVerb::Reject,
        fsm_op: TaskOp::RejectApproval,
    },
    ApprovalDecisionVerbRule {
        wire_decision: "rejected",
        verb: ApprovalDecisionVerb::Reject,
        fsm_op: TaskOp::RejectApproval,
    },
    ApprovalDecisionVerbRule {
        wire_decision: "escalate",
        verb: ApprovalDecisionVerb::Escalate,
        fsm_op: TaskOp::EscalateApproval,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalResolutionDisposition {
    EscalateChain,
    RejectPermissionResume,
    RejectAndCloseTask,
    RefuseAgentCapabilityHandoverToHuman,
    ApproveAutoCompleteFakeProvider,
    ApproveAndResumeExecution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalResolutionDispositionRule {
    pub verb: ApprovalDecisionVerb,
    pub is_agent_channel: Option<bool>,
    pub is_permission_approval: Option<bool>,
    pub has_blocked_capability: Option<bool>,
    pub is_human_authority: Option<bool>,
    pub is_fake_provider: Option<bool>,
    pub disposition: ApprovalResolutionDisposition,
}

// @table:decisions module=s6_escalation_intake object=ApprovalResolutionDisposition
pub const APPROVAL_RESOLUTION_DISPOSITION_TABLE: &[ApprovalResolutionDispositionRule] = &[
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Escalate,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: None,
        is_human_authority: None,
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::EscalateChain,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Reject,
        is_agent_channel: Some(true),
        is_permission_approval: Some(true),
        has_blocked_capability: None,
        is_human_authority: None,
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::RejectPermissionResume,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Reject,
        is_agent_channel: Some(false),
        is_permission_approval: None,
        has_blocked_capability: None,
        is_human_authority: None,
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::RejectAndCloseTask,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Reject,
        is_agent_channel: Some(true),
        is_permission_approval: Some(false),
        has_blocked_capability: None,
        is_human_authority: None,
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::RejectAndCloseTask,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(true),
        is_human_authority: Some(false),
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::RefuseAgentCapabilityHandoverToHuman,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(false),
        is_human_authority: None,
        is_fake_provider: Some(true),
        disposition: ApprovalResolutionDisposition::ApproveAutoCompleteFakeProvider,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(true),
        is_human_authority: Some(true),
        is_fake_provider: Some(true),
        disposition: ApprovalResolutionDisposition::ApproveAutoCompleteFakeProvider,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(false),
        is_human_authority: None,
        is_fake_provider: Some(false),
        disposition: ApprovalResolutionDisposition::ApproveAndResumeExecution,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(true),
        is_human_authority: Some(true),
        is_fake_provider: Some(false),
        disposition: ApprovalResolutionDisposition::ApproveAndResumeExecution,
    },
];

#[derive(Debug, Clone, Copy)]
pub struct S6ApprovalResolutionPolicyTable {
    pub verb_rules: &'static [ApprovalDecisionVerbRule],
    pub disposition_rules: &'static [ApprovalResolutionDispositionRule],
}

pub const DEFAULT_S6_APPROVAL_RESOLUTION_POLICY_TABLE: S6ApprovalResolutionPolicyTable =
    S6ApprovalResolutionPolicyTable {
        verb_rules: APPROVAL_DECISION_VERB_TABLE,
        disposition_rules: APPROVAL_RESOLUTION_DISPOSITION_TABLE,
    };

#[derive(Debug, Clone)]
pub struct ApprovalResolutionRequestBody {
    pub snap: TaskSnapshot,
    pub raw_decision: String,
    pub actor: String,
    pub note: Option<String>,
    pub channel: ha_types::ApprovalChannel,
    pub delivery_event_id: Option<String>,
    pub is_fake_provider: bool,
    pub grant_write_scope: Vec<String>,
}

/// Compact 8-byte hot input port for `S6ApprovalResolutionPlan`.
#[derive(Debug, Clone)]
pub struct ApprovalResolutionRequest(pub Box<ApprovalResolutionRequestBody>);

#[derive(Debug, Clone)]
pub struct ValidatedApprovalResolution {
    body: Box<ApprovalResolutionRequestBody>,
    verb: ApprovalDecisionVerb,
    actor_label: String,
}

#[derive(Debug, Clone)]
struct AdjudicatedApprovalResolution {
    validated: ValidatedApprovalResolution,
    disposition: ApprovalResolutionDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalExecutorHandoffPlan {
    pub from_owner: String,
    pub to_executor: String,
    pub reason: &'static str,
    pub note: String,
}

#[derive(Debug, Clone)]
pub enum AdmittedApprovalResolutionPlan {
    EscalateChain {
        next_approval: PendingApproval,
        reason: String,
        actor_label: String,
        blocked_event_data: std::collections::BTreeMap<String, serde_json::Value>,
        requires_human: bool,
        wake_internal_approver: bool,
    },
    RejectPermissionResume {
        deny_note: String,
        resolved_event_data: std::collections::BTreeMap<String, serde_json::Value>,
        executor_handoff: Option<ApprovalExecutorHandoffPlan>,
    },
    RejectAndCloseTask {
        reject_reason: String,
        resolved_event_data: std::collections::BTreeMap<String, serde_json::Value>,
    },
    RefuseAgentCapabilityHandoverToHuman {
        capability: BlockedCapability,
        blocked_event_data: std::collections::BTreeMap<String, serde_json::Value>,
    },
    ApproveExecution {
        actor_label: String,
        approve_note: String,
        approve_source: &'static str,
        human_raw_note: Option<String>,
        granted_outside_path: Option<String>,
        updated_write_scope: Option<Vec<String>>,
        resolved_event_data: std::collections::BTreeMap<String, serde_json::Value>,
        auto_complete_fake_summary: Option<String>,
        executor_handoff: Option<ApprovalExecutorHandoffPlan>,
    },
}

fn validate_approval_resolution_guard(
    policy: &S6ApprovalResolutionPolicyTable,
    req: ApprovalResolutionRequest,
) -> Result<ValidatedApprovalResolution, String> {
        let body = req.0;
        let norm = body.raw_decision.trim().to_ascii_lowercase();
        let actor_label = mux::mux2_owned(
            body.actor.trim().is_empty(),
            "human".to_string(),
            body.actor.trim().to_string(),
        );
        let verb_rule =
            appsdk_table_engine::find_rule(policy.verb_rules, |r| r.wire_decision == norm)
                .map_err(str::to_string)?;
        let fsm_op = verb_rule.map_or(TaskOp::ApproveApproval, |r| r.fsm_op);
        evaluate_task_transition(
            &body.snap,
            fsm_op,
            &TaskOpContext {
                caller_role: Some(ConsoleAgentRole::from_agent_key(&actor_label)),
                approval_channel: Some(body.channel),
                ..Default::default()
            },
        )?;
        let Some(rule) = verb_rule else {
            return Err(format!(
                "unsupported approval decision: {} (expected approve, reject, or escalate)",
                body.raw_decision
            ));
        };
        Ok(ValidatedApprovalResolution {
            body,
            verb: rule.verb,
            actor_label,
        })
}

fn adjudicate_approval_disposition(
    policy: &S6ApprovalResolutionPolicyTable,
    validated: ValidatedApprovalResolution,
) -> Result<AdjudicatedApprovalResolution, String> {
    let is_agent_channel = cmp::eq(validated.body.channel, ha_types::ApprovalChannel::Agent);
    let is_permission_approval = validated
        .body
        .snap
        .pending_approval
        .as_ref()
        .is_some_and(|a| a.kind == ApprovalKind::Permission);
    let has_blocked_capability = validated
        .body
        .snap
        .pending_approval
        .as_ref()
        .is_some_and(|a| a.blocked_capability.is_some());
    let is_human_authority = validated.body.channel.is_human_authority();
    let is_fake_provider = validated.body.is_fake_provider;

    let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(policy.disposition_rules, |r| {
        r.verb == validated.verb
            && m_opt(r.is_agent_channel, is_agent_channel)
            && m_opt(r.is_permission_approval, is_permission_approval)
            && m_opt(r.has_blocked_capability, has_blocked_capability)
            && m_opt(r.is_human_authority, is_human_authority)
            && m_opt(r.is_fake_provider, is_fake_provider)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "APPROVAL_RESOLUTION_DISPOSITION_TABLE missing rule".to_string())?;

    Ok(AdjudicatedApprovalResolution {
        validated,
        disposition: rule.disposition,
    })
}

fn synthesize_approval_execution_plan(
    _policy: &S6ApprovalResolutionPolicyTable,
    adjudicated: AdjudicatedApprovalResolution,
) -> Result<AdmittedApprovalResolutionPlan, String> {
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    let ValidatedApprovalResolution {
        body, actor_label, ..
    } = adjudicated.validated;
    let trimmed_note = body
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let trimmed_delivery_id = body
        .delivery_event_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let disposition = adjudicated.disposition;
    let is_fake = cmp::eq(
        disposition,
        ApprovalResolutionDisposition::ApproveAutoCompleteFakeProvider,
    );
    let result = 'disp: {
        let ApprovalResolutionDisposition::EscalateChain = disposition else {
            let ApprovalResolutionDisposition::RejectPermissionResume = disposition else {
                let ApprovalResolutionDisposition::RejectAndCloseTask = disposition else {
                    let ApprovalResolutionDisposition::RefuseAgentCapabilityHandoverToHuman =
                        disposition
                    else {
                        let capability = body
                            .snap
                            .pending_approval
                            .as_ref()
                            .and_then(|p| p.blocked_capability);
                        let mut approve_note = body
                            .note
                            .as_deref()
                            .filter(|n| !n.trim().is_empty())
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("已由 {actor_label} 审批通过，继续执行"));
                        capability.map(|cap| {
                            approve_note =
                                format!("{approve_note}\n{}", cap.human_resolution_directive());
                        });
                        let mut am = BTreeMap::new();
                        am.insert("decision".into(), Value::String("approved".into()));
                        am.insert("actor".into(), Value::String(actor_label.clone()));
                        am.insert(
                            "channel".into(),
                            serde_json::to_value(body.channel)
                                .unwrap_or_else(|_| Value::String("agent".into())),
                        );
                        am.insert("grantedDeletion".into(), Value::Bool(false));
                        am.insert("note".into(), Value::String(approve_note.clone()));
                        trimmed_delivery_id.map(|eid| {
                            am.insert("deliveryEventId".into(), Value::String(eid.to_string()));
                        });
                        let granted_outside_path =
                            body.snap.pending_approval.as_ref().and_then(|p| {
                                crate::tool_ops::extract_outside_workspace_path(&p.reason)
                            });
                        granted_outside_path.as_ref().map(|gp| {
                            am.insert("grantedPaths".into(), json!([gp]));
                        });
                        let cleaned_grant_scope: Vec<String> = body
                            .grant_write_scope
                            .iter()
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .fold(Vec::new(), |mut acc, p| {
                                acc.iter()
                                    .any(|existing| existing == p)
                                    .then_some(())
                                    .is_none()
                                    .then(|| acc.push(p.to_string()));
                                acc
                            });
                        let updated_write_scope = logic::not(cleaned_grant_scope.is_empty())
                            .then(|| -> Result<Vec<String>, String> {
                                let holder = body
                                    .snap
                                    .agent_key
                                    .as_deref()
                                    .unwrap_or("");
                                crate::fsm::validate_write_scope_authority(
                                    holder,
                                    body.snap.subagent_role,
                                    body.snap.is_design_member(),
                                    &cleaned_grant_scope,
                                )?;
                                Ok(body
                                    .snap
                                    .write_scope
                                    .iter()
                                    .cloned()
                                    .chain(cleaned_grant_scope.iter().cloned())
                                    .fold(Vec::new(), |mut acc, p| {
                                        acc.iter()
                                            .any(|existing| existing == &p)
                                            .then_some(())
                                            .is_none()
                                            .then(|| acc.push(p));
                                        acc
                                    }))
                            })
                            .transpose()?;
                        updated_write_scope.as_ref().map(|merged| {
                            am.insert("grantedWriteScope".into(), json!(cleaned_grant_scope));
                            am.insert("writeScope".into(), json!(merged));
                        });
                        let is_human_channel =
                            cmp::eq(body.channel, ha_types::ApprovalChannel::Human);
                        let approve_source =
                            mux::mux2(is_human_channel, "answer", "approval_approved");
                        let human_raw_note = mux::mux2_owned(
                            is_human_channel,
                            trimmed_note.map(ToString::to_string),
                            None,
                        );
                        let auto_complete_fake_summary =
                            is_fake.then(|| format!("审批通过后已完成任务：{approve_note}"));
                        let executor_handoff = logic::not(is_fake)
                            .then(|| {
                                body.snap.agent_key.as_deref().and_then(|exec_key| {
                                    let cur_owner =
                                        body.snap.current_owner.as_deref().unwrap_or("");
                                    (!exec_key.trim().is_empty()
                                        && cur_owner != exec_key
                                        && cmp::eq(
                                            ConsoleAgentRole::from_agent_key(exec_key),
                                            ConsoleAgentRole::Implicit,
                                        ))
                                    .then(|| {
                                        ApprovalExecutorHandoffPlan {
                                            from_owner: mux::mux2_owned(
                                                cur_owner.is_empty(),
                                                actor_label.clone(),
                                                cur_owner.to_string(),
                                            ),
                                            to_executor: exec_key.to_string(),
                                            reason: "approval_approved_return_to_executor",
                                            note: approve_note.clone(),
                                        }
                                    })
                                })
                            })
                            .flatten();
                        break 'disp Ok(AdmittedApprovalResolutionPlan::ApproveExecution {
                            actor_label,
                            approve_note,
                            approve_source,
                            human_raw_note,
                            granted_outside_path,
                            updated_write_scope,
                            resolved_event_data: am,
                            auto_complete_fake_summary,
                            executor_handoff,
                        });
                    };
                    let mut next = body.snap.pending_approval.clone().ok_or_else(|| {
                        "capability refusals require a pending approval".to_string()
                    })?;
                    let cap = next.blocked_capability.ok_or_else(|| {
                        "capability refusal requires blocked_capability".to_string()
                    })?;
                    next.current_approver = "human".to_string();
                    next.requires_human = true;
                    next.blocked_capability = Some(cap);
                    let refusal_notice = format!(
                        "[系统 · 审批能力拒绝通知] {actor_label} 的 `approval.approve` 未授予 {cap:?} 能力，                 本次请示已移交人类审批队列，人类尚未处理，不要把它当作人类放行。\n{}\n                 请不要再重试该删除命令；保留目标目录，在收口说明中登记为待人类清理。其余工作继续推进。",
                        cap.agent_approval_limitation()
                    );
                    let mut m = BTreeMap::new();
                    m.insert("reason".into(), Value::String(next.reason.clone()));
                    m.insert("executorDirective".into(), Value::String(refusal_notice));
                    m.insert("question".into(), Value::String(next.reason.clone()));
                    m.insert("proxyAgent".into(), Value::String("human".into()));
                    m.insert(
                        "approvalRefusedReason".into(),
                        Value::String(cap.agent_approval_limitation().to_string()),
                    );
                    serde_json::to_value(&next).ok().map(|v| {
                        m.insert("approval".into(), v);
                    });
                    break 'disp Ok(
                        AdmittedApprovalResolutionPlan::RefuseAgentCapabilityHandoverToHuman {
                            capability: cap,
                            blocked_event_data: m,
                        },
                    );
                };
                let reject_reason = body
                    .note
                    .as_deref()
                    .filter(|n| !n.trim().is_empty())
                    .map(|n| format!("审批被 {actor_label} 明确拒绝：{n}"))
                    .unwrap_or_else(|| {
                        format!("审批被 {actor_label} 明确拒绝，任务执行失败并关闭")
                    });
                let mut rm = BTreeMap::new();
                rm.insert("decision".into(), Value::String("rejected".into()));
                rm.insert("actor".into(), Value::String(actor_label));
                rm.insert(
                    "channel".into(),
                    serde_json::to_value(body.channel)
                        .unwrap_or_else(|_| Value::String("agent".into())),
                );
                rm.insert("note".into(), Value::String(reject_reason.clone()));
                trimmed_delivery_id.map(|eid| {
                    rm.insert("deliveryEventId".into(), Value::String(eid.to_string()));
                });
                break 'disp Ok(AdmittedApprovalResolutionPlan::RejectAndCloseTask {
                    reject_reason,
                    resolved_event_data: rm,
                });
            };
            let deny_note = body
                .note
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .map(|n| {
                    format!(
                        "权限申请被 {actor_label} 拒绝（仅拒绝本次越权申请，任务继续执行）：{n}"
                    )
                })
                .unwrap_or_else(|| {
                    format!("权限申请被 {actor_label} 拒绝（请改用工作区内合规方案继续执行）")
                });
            let mut rm = BTreeMap::new();
            rm.insert("decision".into(), Value::String("rejected".into()));
            rm.insert("actor".into(), Value::String(actor_label.clone()));
            rm.insert("note".into(), Value::String(deny_note.clone()));
            let executor_handoff = body.snap.agent_key.as_deref().and_then(|exec_key| {
                let cur_owner = body.snap.current_owner.as_deref().unwrap_or("");
                (!exec_key.trim().is_empty() && cur_owner != exec_key).then(|| {
                    ApprovalExecutorHandoffPlan {
                        from_owner: mux::mux2_owned(
                            cur_owner.is_empty(),
                            actor_label.clone(),
                            cur_owner.to_string(),
                        ),
                        to_executor: exec_key.to_string(),
                        reason: "approval_rejected_continue",
                        note: deny_note.clone(),
                    }
                })
            });
            break 'disp Ok(AdmittedApprovalResolutionPlan::RejectPermissionResume {
                deny_note,
                resolved_event_data: rm,
                executor_handoff,
            });
        };
        let mut next_approval =
            body.snap.pending_approval.clone().ok_or_else(|| {
                "当前任务不存在待处理的审批请求，框架拒绝凭空补造审批".to_string()
            })?;
        let reason = trimmed_note
            .map(ToString::to_string)
            .or_else(|| {
                let existing = next_approval.reason.trim();
                (!existing.is_empty()).then(|| existing.to_string())
            })
            .ok_or_else(|| {
                "升级审批缺少明确的审批原因（note），框架不自动填充默认文案".to_string()
            })?;
        next_approval.reason = reason.clone();
        let step = crate::fsm::resolve_next_approval_escalation(
            &next_approval.current_approver,
            &next_approval.escalation_chain,
            next_approval.blocked_capability.is_some(),
        )?;
        next_approval.current_approver = step.next_approver.clone();
        next_approval.requires_human = step.requires_human;

        let mut m = BTreeMap::new();
        m.insert("reason".into(), Value::String(reason.clone()));
        m.insert(
            "proxyAgent".into(),
            Value::String(next_approval.origin_initiator.clone()),
        );
        serde_json::to_value(&next_approval).ok().map(|v| {
            m.insert("approval".into(), v);
        });
        break 'disp Ok(AdmittedApprovalResolutionPlan::EscalateChain {
            next_approval,
            reason,
            actor_label,
            blocked_event_data: m,
            requires_human: step.requires_human,
            wake_internal_approver: step.wake_internal_approver,
        });
    };
    result
}

/// Single authoritative S6 approval resolution planning chip (`S6ApprovalResolutionPlan`).
#[compile_chips(typed)]
pub fn s6_approval_resolution_plan(
) -> impl CompositeChip<S6ApprovalResolutionPolicyTable, ApprovalResolutionRequest, AdmittedApprovalResolutionPlan> {
    StaticChain::bind_chips(
        "S6ApprovalResolutionPlan",
        "approval_resolution_request",
        "admitted_approval_resolution_plan",
        [
            Chip::new(
                "L0FsmGuard",
                "approval_resolution_request",
                "validated_approval_resolution",
                Effect::Pure,
                validate_approval_resolution_guard,
            ),
            Chip::new(
                "AdjudicateApprovalDisposition",
                "validated_approval_resolution",
                "adjudicated_approval_resolution",
                Effect::Pure,
                adjudicate_approval_disposition,
            ),
            Chip::new(
                "SynthesizeApprovalExecutionPlan",
                "adjudicated_approval_resolution",
                "admitted_approval_resolution_plan",
                Effect::Pure,
                synthesize_approval_execution_plan,
            ),
        ],
    )
}
