// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 3. S6ChatIntakeRouteChip: ValidateChatIntakeInput -> AdjudicateChatIntakeDispatch
// ---------------------------------------------------------------------------

/// Evaluates whether `agent_key` is genuinely busy or preemptible for human-origin chat input
/// using `CONTROL_PLANE_PREEMPTION_TABLE` and `effective_runtime_slot`.
const PREEMPTIBLE_ACTIVE_STATUSES: &[TaskStatus] =
    &[TaskStatus::Running, TaskStatus::Queued, TaskStatus::Created];

pub fn evaluate_chat_preemption_for_session_iter<'a>(
    agent_key: &str,
    session_id: Option<&str>,
    active_tasks: impl IntoIterator<Item = &'a TaskSnapshot>,
) -> ChatPreemptionDisposition {
    let target_slot = ha_types::effective_session_slot_key(agent_key, session_id);
    let is_control_plane =
        lookup_role_policy_for_key(agent_key, None, is_design_agent_key(agent_key))
            .is_control_plane_slot;
    let mut has_active_human = false;
    let mut has_active_bg = false;
    for t in active_tasks {
        let genuinely_running = logic::and3(
            logic::not(t.archived),
            cmp::ne(t.stage, Some(TaskStage::Closed)),
            PREEMPTIBLE_ACTIVE_STATUSES.contains(&t.status),
        );
        let task_slot = ha_types::task_projection_core::effective_runtime_session_slot(t);
        let matched = logic::and(genuinely_running, cmp::eq(task_slot.as_str(), target_slot.as_str()));
        has_active_human = has_active_human || logic::and(matched, t.last_input_is_human_origin);
        has_active_bg = has_active_bg || logic::and(matched, logic::not(t.last_input_is_human_origin));
    }
    let action = evaluate_control_plane_preemption(ControlPlanePreemptionFacts {
        is_control_plane,
        incoming_is_human_origin: true,
        has_active_human_turn: has_active_human,
        has_active_background_turn: has_active_bg,
    });
    mux::mux2(
        cmp::eq(action, ControlPlanePreemptionAction::AdmitImmediately),
        ChatPreemptionDisposition::Idle,
        mux::mux2(
            cmp::eq(
                action,
                ControlPlanePreemptionAction::PreemptActiveBackground,
            ),
            ChatPreemptionDisposition::PreemptActiveBackground,
            ChatPreemptionDisposition::SerializeWait,
        ),
    )
}

pub fn evaluate_chat_preemption_for_agent_iter<'a>(
    agent_key: &str,
    active_tasks: impl IntoIterator<Item = &'a TaskSnapshot>,
) -> ChatPreemptionDisposition {
    evaluate_chat_preemption_for_session_iter(agent_key, None, active_tasks)
}

fn map_slash_kind(kind: SessionSlashCommandKind) -> ChatSlashCommandKind {
    mux::mux2(
        cmp::eq(kind, SessionSlashCommandKind::Compact),
        ChatSlashCommandKind::Compact,
        mux::mux2(
            cmp::eq(kind, SessionSlashCommandKind::Clear),
            ChatSlashCommandKind::Clear,
            mux::mux2(
                cmp::eq(kind, SessionSlashCommandKind::Side),
                ChatSlashCommandKind::Side,
                ChatSlashCommandKind::New,
            ),
        ),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatIntakeTargetTaskAccessFacts {
    pub agent_is_tech_master: bool,
    pub target_is_tech_master_direct_session: bool,
    pub agent_matches_target_actor: bool,
    pub target_belongs_to_agent_project: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatIntakeTargetTaskAccessRule {
    pub agent_is_tech_master: Option<bool>,
    pub target_is_tech_master_direct_session: Option<bool>,
    pub agent_matches_target_actor: Option<bool>,
    pub target_belongs_to_agent_project: Option<bool>,
    pub allowed: bool,
}

// @table:decisions object=ChatIntakeTargetTaskAccess module=s6_escalation_intake
// Blocks cross-session ResumeWaiting / Enqueue / SteerTask between `:tech_master` and
// `:explicit` / `:implicit` / `global:ceo` even inside the same project or after `ask.agent`
// temporarily moves `current_owner` onto `:explicit`.
pub const CHAT_INTAKE_TARGET_TASK_ACCESS_TABLE: &[ChatIntakeTargetTaskAccessRule] = &[
    ChatIntakeTargetTaskAccessRule {
        agent_is_tech_master: Some(false),
        target_is_tech_master_direct_session: Some(true),
        agent_matches_target_actor: None,
        target_belongs_to_agent_project: None,
        allowed: false,
    },
    ChatIntakeTargetTaskAccessRule {
        agent_is_tech_master: None,
        target_is_tech_master_direct_session: None,
        agent_matches_target_actor: Some(true),
        target_belongs_to_agent_project: None,
        allowed: true,
    },
    ChatIntakeTargetTaskAccessRule {
        agent_is_tech_master: Some(true),
        target_is_tech_master_direct_session: None,
        agent_matches_target_actor: Some(false),
        target_belongs_to_agent_project: None,
        allowed: false,
    },
    ChatIntakeTargetTaskAccessRule {
        agent_is_tech_master: Some(false),
        target_is_tech_master_direct_session: Some(false),
        agent_matches_target_actor: Some(false),
        target_belongs_to_agent_project: Some(true),
        allowed: true,
    },
    ChatIntakeTargetTaskAccessRule {
        agent_is_tech_master: Some(false),
        target_is_tech_master_direct_session: Some(false),
        agent_matches_target_actor: Some(false),
        target_belongs_to_agent_project: Some(false),
        allowed: false,
    },
];

pub fn evaluate_chat_intake_target_task_access(facts: ChatIntakeTargetTaskAccessFacts) -> bool {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::decide(
        &CHAT_INTAKE_TARGET_TASK_ACCESS_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            m(r.agent_is_tech_master, facts.agent_is_tech_master)
                && m(
                    r.target_is_tech_master_direct_session,
                    facts.target_is_tech_master_direct_session,
                )
                && m(
                    r.agent_matches_target_actor,
                    facts.agent_matches_target_actor,
                )
                && m(
                    r.target_belongs_to_agent_project,
                    facts.target_belongs_to_agent_project,
                )
        },
        |__r| Ok(*__r),
    )
    .expect("CHAT_INTAKE_TARGET_TASK_ACCESS_TABLE evaluation must not fail")
    .into_iter()
    .next()
    .expect("CHAT_INTAKE_TARGET_TASK_ACCESS_TABLE must cover all boolean combinations")
    .allowed
}

/// Step 1 (`s6_chat_intake_route`): validates canonical chat agent identity, normalizes provider
/// and delivery idempotency fields, detects session slash commands, and enforces target task
/// existence, project scope, and strict Explicit vs TechMaster session isolation.
fn validate_chat_intake_input<'a>(
    ctx: &ChatIntakeContext,
    req: ChatIntakeRouteRequest<'a>,
) -> Result<ValidatedChatIntake, String> {
    let agent = chat_agent(req.raw_agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY))
        .map_err(|e| KernelError::from(e).to_string())?;
    let chosen_provider = req
        .provider_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let delivery_event_id = req
        .delivery_event_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let allow_slash = logic::and(
        logic::not(ctx.is_replay_cutoff),
        logic::not(ctx.disable_slash_commands),
    );
    let slash_command = allow_slash
        .then(|| {
            parse_session_slash_command(req.text)
                .map(|cmd| (map_slash_kind(cmd.kind), cmd.command, cmd.args))
        })
        .flatten();

    let needs_target_access = logic::and(slash_command.is_none(), ctx.target_task_id.is_some());
    let access_forbidden = mux::mux2_lazy(
        needs_target_access,
        ctx.target_task.as_ref(),
        |target| {
            target.is_none_or(|snap| {
                let resolved_tm_owner = ctx
                    .target_isolated_direct_session_owner
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        [
                            snap.agent_key.as_deref(),
                            snap.current_owner.as_deref(),
                            snap.creator_id.as_deref(),
                        ]
                        .into_iter()
                        .flatten()
                        .map(str::trim)
                        .find(|ak| {
                            ConsoleAgentRole::from_agent_key(ak) == ConsoleAgentRole::TechMaster
                        })
                        .map(str::to_string)
                    });
                let agent_is_tech_master = agent.role == ConsoleAgentRole::TechMaster;
                let agent_matches_target_actor = snap.agent_key.as_deref()
                    == Some(agent.canonical.as_str())
                    || snap.current_owner.as_deref() == Some(agent.canonical.as_str())
                    || (agent_is_tech_master
                        && resolved_tm_owner.as_deref() == Some(agent.canonical.as_str()));
                !evaluate_chat_intake_target_task_access(ChatIntakeTargetTaskAccessFacts {
                    agent_is_tech_master,
                    target_is_tech_master_direct_session: resolved_tm_owner.is_some(),
                    agent_matches_target_actor,
                    target_belongs_to_agent_project: ctx.target_task_belongs_to_agent_project,
                })
            })
        },
        |_| false,
    );
    let Some(()) = logic::not(access_forbidden).then_some(()) else {
        return Err(KernelError::from(IntakeFailure::Forbidden).to_string());
    };

    Ok(ValidatedChatIntake::mint(
        ha_types::ontology::__mint_seal(),
        ha_types::ontology::ValidatedChatIntakeInput {
            agent,
            text: req.text.to_string(),
            target_task_id: ctx.target_task_id.clone(),
            chosen_provider,
            mode: ctx.mode.clone(),
            delivery_event_id,
            is_replay_cutoff: ctx.is_replay_cutoff,
            slash_command,
        },
    ))
}

/// Step 2 (`s6_chat_intake_route`): adjudicates slash commands vs control-plane preemption,
/// waiting-approval resumption, FIFO queue admission, active-task steer, or fresh classification.
fn adjudicate_non_slash_dispatch(
    ctx: &ChatIntakeContext,
    validated: ValidatedChatIntake,
    preemption: ChatPreemptionDisposition,
) -> Result<AdmittedChatIntakeRoute, String> {
    let validated = validated.into_parts();
    let target_slot = ha_types::effective_session_slot_key(
        validated.agent.canonical.as_str(),
        ctx.session_id.as_deref(),
    );
    let live_own_slot_tid = ctx
        .agent_live_tasks
        .iter()
        .find(|t| {
            ha_types::task_projection_core::effective_runtime_session_slot(t) == target_slot
                && t.status.is_live()
                && cmp::eq(t.interactive_mode, ctx.interactive_mode)
                && can_steer(&validated.agent, t)
        })
        .map(|t| t.task_id.clone());

    let queue_busy = logic::or(
        cmp::eq(preemption, ChatPreemptionDisposition::SerializeWait),
        logic::and(
            logic::not(cmp::eq(
                preemption,
                ChatPreemptionDisposition::PreemptActiveBackground,
            )),
            live_own_slot_tid.is_some(),
        ),
    );

    let route = mux::mux2_lazy(
        validated.is_replay_cutoff,
        (),
        |_| Ok(ChatRoute::Classify),
        |_| {
            chat_route(validated.mode.as_deref(), queue_busy)
                .map_err(|e| KernelError::from(e).to_string())
        },
    )?;

    let waiting_branch = logic::and3(
        logic::not(validated.is_replay_cutoff),
        validated.target_task_id.is_some(),
        ctx.target_task.is_some(),
    );
    let waiting_on_human = ctx.target_task.as_ref().is_some_and(|snap| {
        is_task_op_enabled(
            &enabled_task_operations(snap, &TaskOpContext::default()),
            TaskOp::AcceptHumanReply,
        )
    });
    let is_waiting_response = logic::and(waiting_branch, waiting_on_human);
    let Some(()) = logic::not(is_waiting_response).then_some(()) else {
        let wtid = validated
            .target_task_id
            .clone()
            .expect("waiting branch checked");
        let snap = ctx.target_task.as_ref().expect("waiting branch checked");
        let is_permission = snap
            .pending_approval
            .as_ref()
            .is_some_and(|approval| approval.kind == ApprovalKind::Permission);
        let Some(()) = logic::not(is_permission).then_some(()) else {
            return Err("权限申请须通过明确的授权操作处理".to_string());
        };
        return Ok(AdmittedChatIntakeRoute::mint(
            ha_types::ontology::__mint_seal(),
            validated.agent,
            validated.chosen_provider,
            validated.delivery_event_id,
            preemption,
            ChatIntakeDispatchKind::ResumeWaiting {
                waiting_task_id: wtid,
            },
        ));
    };

    let queue_branch = logic::and(
        logic::not(validated.is_replay_cutoff),
        cmp::eq(route, ChatRoute::Queue),
    );
    let Some(()) = logic::not(queue_branch).then_some(()) else {
        let forbidden = ctx
            .target_task
            .as_ref()
            .is_some_and(|t| !can_steer(&validated.agent, t));
        let Some(()) = logic::not(forbidden).then_some(()) else {
            return Err(KernelError::from(IntakeFailure::Forbidden).to_string());
        };
        return Ok(AdmittedChatIntakeRoute::mint(
            ha_types::ontology::__mint_seal(),
            validated.agent,
            validated.chosen_provider,
            validated.delivery_event_id,
            preemption,
            ChatIntakeDispatchKind::Enqueue {
                task_id: validated.target_task_id,
            },
        ));
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ChatIntakeBusyDispatchAction {
        RouteUnsteered,
        SteerExplicitTarget,
    }

    struct ChatIntakeBusyDispatchRule {
        is_replay_cutoff: Option<bool>,
        route_is_steer: Option<bool>,
        has_target_task_id: Option<bool>,
        has_live_own_slot_task: Option<bool>,
        action: ChatIntakeBusyDispatchAction,
    }

    // @table:decisions object=ChatIntakeBusyDispatch module=s6_escalation_intake
    const CHAT_INTAKE_BUSY_DISPATCH_TABLE: &[ChatIntakeBusyDispatchRule] = &[
        ChatIntakeBusyDispatchRule {
            is_replay_cutoff: Some(true),
            route_is_steer: None,
            has_target_task_id: None,
            has_live_own_slot_task: None,
            action: ChatIntakeBusyDispatchAction::RouteUnsteered,
        },
        ChatIntakeBusyDispatchRule {
            is_replay_cutoff: Some(false),
            route_is_steer: Some(false),
            has_target_task_id: None,
            has_live_own_slot_task: None,
            action: ChatIntakeBusyDispatchAction::RouteUnsteered,
        },
        ChatIntakeBusyDispatchRule {
            is_replay_cutoff: Some(false),
            route_is_steer: Some(true),
            has_target_task_id: Some(true),
            has_live_own_slot_task: None,
            action: ChatIntakeBusyDispatchAction::SteerExplicitTarget,
        },
        ChatIntakeBusyDispatchRule {
            is_replay_cutoff: Some(false),
            route_is_steer: Some(true),
            has_target_task_id: Some(false),
            has_live_own_slot_task: None,
            action: ChatIntakeBusyDispatchAction::RouteUnsteered,
        },
    ];

    let busy_dispatch_rule = appsdk_table_engine::find_rule(CHAT_INTAKE_BUSY_DISPATCH_TABLE, |r| {
        r.is_replay_cutoff.is_none_or(|v| v == validated.is_replay_cutoff)
            && r.route_is_steer.is_none_or(|v| v == (route == ChatRoute::Steer))
            && r.has_target_task_id
                .is_none_or(|v| v == validated.target_task_id.is_some())
            && r.has_live_own_slot_task
                .is_none_or(|v| v == live_own_slot_tid.is_some())
    })
    .map_err(|code| code.to_string())?
    .ok_or_else(|| "CHAT_INTAKE_BUSY_DISPATCH_TABLE_NO_MATCH".to_string())?;

    let busy_action = busy_dispatch_rule.action;
    let steer_tid = mux::mux2_lazy(
        cmp::eq(busy_action, ChatIntakeBusyDispatchAction::SteerExplicitTarget),
        (),
        |_| {
            let tid = validated
                .target_task_id
                .clone()
                .expect("has_target_task_id validated by table");
            authorize_intake(
                &validated.agent,
                &ExplicitIntakeDecision::RouteTask {
                    task_id: tid.clone(),
                    action: "steer".to_string(),
                    directive: validated.text.clone(),
                },
                ctx.target_task.as_ref(),
                false,
                false,
            )
            .map_err(|e| KernelError::from(e).to_string())?;
            Ok::<Option<String>, String>(Some(tid))
        },
        |_| Ok(None),
    )?;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum UnsteeredIntakeMode {
        ClassifyViaAuxiliaryModel,
    }

    struct UnsteeredIntakeRouteRule {
        is_replay_cutoff: Option<bool>,
        is_fake_provider: Option<bool>,
        can_route_cross_project: Option<bool>,
        has_active_own_slot_task: Option<bool>,
        mode: UnsteeredIntakeMode,
    }

    // Scheme B (zero-intelligence routing): all unsteered requests route through
    // `ClassifyViaAuxiliaryModel` so the intake LLM handles intent classification,
    // multi-action splitting, and task targeting instead of bypassing classification
    // with rigid local dispatch.
    // @table:decisions object=ChatIntake kind=unsteered_fastpath_routing module=s6_escalation_intake
    const CHAT_INTAKE_UNSTEERED_ROUTE_TABLE: &[UnsteeredIntakeRouteRule] = &[
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: None,
            can_route_cross_project: None,
            has_active_own_slot_task: None,
            mode: UnsteeredIntakeMode::ClassifyViaAuxiliaryModel,
        },
    ];

    let dispatch = mux::mux2_lazy(
        steer_tid.is_some(),
        (),
        |_| -> Result<ChatIntakeDispatchKind, String> {
            Ok(ChatIntakeDispatchKind::SteerTask {
                task_id: steer_tid.clone().expect("steer tid checked"),
            })
        },
        |_| {
            let can_route_cross_project = crate::fsm::lookup_scope_visibility(
                ha_types::ConsoleAgentRole::from_agent_key(validated.agent.canonical.as_str()),
            )
            .can_route_cross_project;
            let target_slot = ha_types::effective_session_slot_key(
                validated.agent.canonical.as_str(),
                ctx.session_id.as_deref(),
            );
            let own_slot_steerable_count = ctx
                .agent_live_tasks
                .iter()
                .filter(|t| {
                    ha_types::task_projection_core::effective_runtime_session_slot(t)
                        == target_slot
                        && t.status.is_live()
                        && can_steer(&validated.agent, t)
                })
                .count();
            let has_active_own_slot_task = own_slot_steerable_count >= 1;
            let matched = appsdk_table_engine::find_rule(CHAT_INTAKE_UNSTEERED_ROUTE_TABLE, |r| {
                r.is_replay_cutoff.is_none_or(|v| v == validated.is_replay_cutoff)
                    && r.is_fake_provider.is_none_or(|v| v == ctx.is_fake_provider)
                    && r.can_route_cross_project.is_none_or(|v| v == can_route_cross_project)
                    && r.has_active_own_slot_task
                        .is_none_or(|v| v == has_active_own_slot_task)
            })
            .map_err(|code| code.to_string())?
            .ok_or_else(|| "CHAT_INTAKE_UNSTEERED_ROUTE_TABLE_NO_MATCH".to_string())?;

            Ok(mux::mux2_owned(
                cmp::eq(matched.mode, UnsteeredIntakeMode::ClassifyViaAuxiliaryModel),
                ChatIntakeDispatchKind::ClassifyNewOrSteer,
                ChatIntakeDispatchKind::DirectLocalDispatch {
                    title: ha_types::PENDING_REQUIREMENT_TITLE.to_string(),
                },
            ))
        },
    )?;

    Ok(AdmittedChatIntakeRoute::mint(
        ha_types::ontology::__mint_seal(),
        validated.agent,
        validated.chosen_provider,
        validated.delivery_event_id,
        preemption,
        dispatch,
    ))
}

fn adjudicate_chat_intake_dispatch(
    ctx: &ChatIntakeContext,
    validated: ValidatedChatIntake,
) -> Result<AdmittedChatIntakeRoute, String> {
    let preemption = evaluate_chat_preemption_for_session_iter(
        validated.agent().canonical.as_str(),
        ctx.session_id.as_deref(),
        ctx.active_tasks.iter(),
    );
    let has_slash = validated.slash_command().is_some();
    mux::mux2_lazy(
        has_slash,
        (validated, preemption),
        |(validated, preemption)| {
            let mut parts = validated.into_parts();
            let (kind, command, args) = parts
                .slash_command
                .take()
                .expect("slash command checked");
            let blocked = logic::and(
                cmp::eq(kind, ChatSlashCommandKind::Compact),
                cmp::eq(preemption, ChatPreemptionDisposition::SerializeWait),
            );
            let Some(()) = logic::not(blocked).then_some(()) else {
                return Err(
                    "当前会话仍有运行中任务，请等待完成或先停止后再执行 /compact。".to_string(),
                );
            };
            Ok(AdmittedChatIntakeRoute::mint(
                ha_types::ontology::__mint_seal(),
                parts.agent,
                parts.chosen_provider,
                parts.delivery_event_id,
                preemption,
                ChatIntakeDispatchKind::SlashCommand {
                    kind,
                    command: command.to_string(),
                    args,
                },
            ))
        },
        |(validated, preemption)| {
            adjudicate_non_slash_dispatch(ctx, validated, preemption)
        },
    )
}

pub const CHIP_CHAIN_S6_CHAT_INTAKE_ROUTE: ChipChainSpec<2> = ChipChainSpec::new(
    "S6ChatIntakeRoute",
    "chat_intake_route_request",
    "admitted_chat_intake_route",
    [
        ChipStepSpec::new("ValidateChatIntakeInput", "chat_intake_route_request", "validated_chat_intake", Effect::Pure),
        ChipStepSpec::new("AdjudicateChatIntakeDispatch", "validated_chat_intake", "admitted_chat_intake_route", Effect::Pure),
    ],
);

/// Compile-time wired S6 chat intake routing chip (`S6ChatIntakeRoute`).

pub fn s6_chat_intake_route<'a>(
) -> impl CompositeChip<ChatIntakeContext, ChatIntakeRouteRequest<'a>, AdmittedChatIntakeRoute> {
    Chain2::new(
        &CHIP_CHAIN_S6_CHAT_INTAKE_ROUTE,
        validate_chat_intake_input,
        adjudicate_chat_intake_dispatch,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_live_task() -> TaskSnapshot {
        serde_json::from_value(json!({
            "taskId": "task-live-1",
            "title": "现有任务",
            "directive": "处理现有需求",
            "projectId": "demo",
            "agentKey": "demo:explicit",
            "currentOwner": "demo:explicit",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-31T00:00:00Z",
            "updatedAt": "2026-12-31T00:00:00Z"
        }))
        .expect("deserialize live task")
    }

    #[test]
    fn unbound_steer_and_real_provider_unsteered_route_to_classify() {
        let live = sample_live_task();
        let ctx_unbound_steer = ChatIntakeContext {
            active_tasks: vec![live.clone()],
            agent_live_tasks: vec![live.clone()],
            target_task_id: None,
            target_task: None,
            target_task_belongs_to_agent_project: false,
            target_isolated_direct_session_owner: None,
            session_id: None,
            mode: Some("steer".to_string()),
            interactive_mode: None,
            is_replay_cutoff: false,
            is_fake_provider: false,
            disable_slash_commands: false,
        };
        let req = ChatIntakeRouteRequest {
            raw_agent_key: Some("demo:explicit"),
            text: "补充需求",
            provider_id: None,
            delivery_event_id: None,
        };
        let admitted = s6_chat_intake_route()
            .run(&ctx_unbound_steer, req)
            .expect("unbound steer route");
        assert!(
            matches!(admitted.dispatch(), ChatIntakeDispatchKind::ClassifyNewOrSteer),
            "unbound mode=steer with live own-slot task must classify instead of blind steer, got: {:?}",
            admitted.dispatch()
        );

        let ctx_explicit_steer = ChatIntakeContext {
            target_task_id: Some("task-live-1".to_string()),
            target_task: Some(live),
            target_task_belongs_to_agent_project: true,
            ..ctx_unbound_steer
        };
        let admitted_explicit = s6_chat_intake_route()
            .run(&ctx_explicit_steer, req)
            .expect("explicit steer route");
        assert!(matches!(
            admitted_explicit.dispatch(),
            ChatIntakeDispatchKind::SteerTask { task_id } if task_id == "task-live-1"
        ));
    }
}
