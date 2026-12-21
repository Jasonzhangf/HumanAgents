use super::*;

// ---------------------------------------------------------------------------
// 3. S6ChatIntakeRouteChip: ValidateChatIntakeInput -> AdjudicateChatIntakeDispatch
// ---------------------------------------------------------------------------

/// Evaluates whether `agent_key` is genuinely busy or preemptible for human-origin chat input
/// using `CONTROL_PLANE_PREEMPTION_TABLE` and `effective_runtime_slot`.
pub fn evaluate_chat_preemption_for_agent_iter<'a>(
    agent_key: &str,
    active_tasks: impl IntoIterator<Item = &'a TaskSnapshot>,
) -> ChatPreemptionDisposition {
    let is_control_plane =
        lookup_role_policy_for_key(agent_key, None, is_design_agent_key(agent_key))
            .is_control_plane_slot;
    let mut has_active_human = false;
    let mut has_active_bg = false;
    for t in active_tasks {
        let genuinely_running = !t.archived
            && t.stage != Some(TaskStage::Closed)
            && matches!(
                t.status,
                TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
            );
        if genuinely_running && effective_runtime_slot(t) == agent_key {
            if t.last_input_is_human_origin {
                has_active_human = true;
            } else {
                has_active_bg = true;
            }
        }
    }
    match evaluate_control_plane_preemption(ControlPlanePreemptionFacts {
        is_control_plane,
        incoming_is_human_origin: true,
        has_active_human_turn: has_active_human,
        has_active_background_turn: has_active_bg,
    }) {
        ControlPlanePreemptionAction::AdmitImmediately => ChatPreemptionDisposition::Idle,
        ControlPlanePreemptionAction::PreemptActiveBackground => {
            ChatPreemptionDisposition::PreemptActiveBackground
        }
        ControlPlanePreemptionAction::SerializeWait => ChatPreemptionDisposition::SerializeWait,
    }
}

pub fn evaluate_chat_preemption_for_agent(
    agent_key: &str,
    active_tasks: &[TaskSnapshot],
) -> ChatPreemptionDisposition {
    evaluate_chat_preemption_for_agent_iter(agent_key, active_tasks.iter())
}

fn map_slash_kind(kind: SessionSlashCommandKind) -> ChatSlashCommandKind {
    match kind {
        SessionSlashCommandKind::Compact => ChatSlashCommandKind::Compact,
        SessionSlashCommandKind::Clear => ChatSlashCommandKind::Clear,
        SessionSlashCommandKind::New => ChatSlashCommandKind::New,
    }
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

    let slash_command = if !ctx.is_replay_cutoff && !ctx.disable_slash_commands {
        parse_session_slash_command(req.text)
            .map(|cmd| (map_slash_kind(cmd.kind), cmd.command, cmd.args))
    } else {
        None
    };

    if slash_command.is_none() && ctx.target_task_id.is_some() {
        let Some(ref target) = ctx.target_task else {
            return Err(KernelError::from(IntakeFailure::Forbidden).to_string());
        };
        let agent_is_tech_master = agent.role == ConsoleAgentRole::TechMaster;
        let resolved_tm_owner = ctx
            .target_isolated_direct_session_owner
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                [
                    target.agent_key.as_deref(),
                    target.current_owner.as_deref(),
                    target.creator_id.as_deref(),
                ]
                .into_iter()
                .flatten()
                .map(str::trim)
                .find(|ak| ConsoleAgentRole::from_agent_key(ak) == ConsoleAgentRole::TechMaster)
            });
        let target_is_tech_master_direct_session = resolved_tm_owner.is_some();
        let agent_matches_target_actor = target.agent_key.as_deref()
            == Some(agent.canonical.as_str())
            || target.current_owner.as_deref() == Some(agent.canonical.as_str())
            || (agent_is_tech_master && resolved_tm_owner == Some(agent.canonical.as_str()));
        if !evaluate_chat_intake_target_task_access(ChatIntakeTargetTaskAccessFacts {
            agent_is_tech_master,
            target_is_tech_master_direct_session,
            agent_matches_target_actor,
            target_belongs_to_agent_project: ctx.target_task_belongs_to_agent_project,
        }) {
            return Err(KernelError::from(IntakeFailure::Forbidden).to_string());
        }
    }

    Ok(ValidatedChatIntake {
        agent,
        text: req.text.to_string(),
        target_task_id: ctx.target_task_id.clone(),
        chosen_provider,
        mode: ctx.mode.clone(),
        delivery_event_id,
        is_replay_cutoff: ctx.is_replay_cutoff,
        slash_command,
    })
}

/// Step 2 (`s6_chat_intake_route`): adjudicates slash commands vs control-plane preemption,
/// waiting-approval resumption, FIFO queue admission, active-task steer, or fresh classification.
fn adjudicate_chat_intake_dispatch(
    ctx: &ChatIntakeContext,
    validated: ValidatedChatIntake,
) -> Result<AdmittedChatIntakeRoute, String> {
    let preemption =
        evaluate_chat_preemption_for_agent(validated.agent.canonical.as_str(), &ctx.active_tasks);

    if let Some((kind, command, args)) = validated.slash_command {
        if kind == ChatSlashCommandKind::Compact && preemption == ChatPreemptionDisposition::SerializeWait {
            return Err(
                "当前会话仍有运行中任务，请等待完成或先停止后再执行 /compact。".to_string(),
            );
        }
        return Ok(AdmittedChatIntakeRoute {
            agent: validated.agent,
            chosen_provider: validated.chosen_provider,
            delivery_event_id: validated.delivery_event_id,
            preemption,
            dispatch: ChatIntakeDispatchKind::SlashCommand {
                kind,
                command: command.to_string(),
                args,
            },
        });
    }

    let route = if validated.is_replay_cutoff {
        ChatRoute::Classify
    } else {
        chat_route(
            validated.mode.as_deref(),
            preemption == ChatPreemptionDisposition::SerializeWait,
        )
        .map_err(|e| KernelError::from(e).to_string())?
    };

    if !validated.is_replay_cutoff {
        if let (Some(wtid), Some(ref snap)) = (
            validated.target_task_id.as_deref(),
            ctx.target_task.as_ref(),
        ) {
            let waiting_on_human = is_task_op_enabled(
                &enabled_task_operations(snap, &TaskOpContext::default()),
                TaskOp::AcceptHumanReply,
            );
            if waiting_on_human {
                if snap
                    .pending_approval
                    .as_ref()
                    .is_some_and(|approval| approval.kind == ApprovalKind::Permission)
                {
                    return Err("权限申请须通过明确的授权操作处理".to_string());
                }
                return Ok(AdmittedChatIntakeRoute {
                    agent: validated.agent,
                    chosen_provider: validated.chosen_provider,
                    delivery_event_id: validated.delivery_event_id,
                    preemption,
                    dispatch: ChatIntakeDispatchKind::ResumeWaiting {
                        waiting_task_id: wtid.to_string(),
                    },
                });
            }
        }

        if route == ChatRoute::Queue {
            if ctx
                .target_task
                .as_ref()
                .is_some_and(|t| !can_steer(&validated.agent, t))
            {
                return Err(KernelError::from(IntakeFailure::Forbidden).to_string());
            }
            return Ok(AdmittedChatIntakeRoute {
                agent: validated.agent,
                chosen_provider: validated.chosen_provider,
                delivery_event_id: validated.delivery_event_id,
                preemption,
                dispatch: ChatIntakeDispatchKind::Enqueue {
                    task_id: validated.target_task_id,
                },
            });
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ChatIntakeBusyDispatchAction {
        RouteUnsteered,
        SteerExplicitTarget,
        SteerLiveOwnSlot,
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
            has_live_own_slot_task: Some(true),
            action: ChatIntakeBusyDispatchAction::SteerLiveOwnSlot,
        },
        ChatIntakeBusyDispatchRule {
            is_replay_cutoff: Some(false),
            route_is_steer: Some(true),
            has_target_task_id: Some(false),
            has_live_own_slot_task: Some(false),
            action: ChatIntakeBusyDispatchAction::RouteUnsteered,
        },
    ];

    let live_own_slot_tid = ctx
        .agent_live_tasks
        .iter()
        .find(|t| {
            effective_runtime_slot(t) == validated.agent.canonical.as_str()
                && t.status.is_live()
                && can_steer(&validated.agent, t)
        })
        .map(|t| t.task_id.clone());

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

    let steer_tid = match busy_dispatch_rule.action {
        ChatIntakeBusyDispatchAction::RouteUnsteered => None,
        ChatIntakeBusyDispatchAction::SteerExplicitTarget => {
            let tid = validated
                .target_task_id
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
            Some(tid)
        }
        ChatIntakeBusyDispatchAction::SteerLiveOwnSlot => live_own_slot_tid,
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum UnsteeredIntakeMode {
        DirectLocalDispatch,
        ClassifyViaAuxiliaryModel,
    }

    struct UnsteeredIntakeRouteRule {
        is_replay_cutoff: Option<bool>,
        is_fake_provider: Option<bool>,
        can_route_cross_project: Option<bool>,
        has_active_own_slot_task: Option<bool>,
        mode: UnsteeredIntakeMode,
    }

    // Project Interaction Agent (`!can_route_cross_project`) skips the auxiliary Intake LLM
    // round-trip in 0ms (`DirectLocalDispatch`) ONLY when zero live steerable tasks sit on its
    // own control-plane slot. Whenever `>= 1` live steerable own-slot task exists, route through
    // `ClassifyViaAuxiliaryModel` so user input is classified as supplement/amendment vs a new
    // independent requirement instead of blindly creating a second task. CEO
    // (`can_route_cross_project = true`) still classifies cross-project requests via model.
    // @table:decisions object=ChatIntake kind=unsteered_fastpath_routing module=s6_escalation_intake
    const CHAT_INTAKE_UNSTEERED_ROUTE_TABLE: &[UnsteeredIntakeRouteRule] = &[
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: Some(true),
            can_route_cross_project: None,
            has_active_own_slot_task: None,
            mode: UnsteeredIntakeMode::ClassifyViaAuxiliaryModel,
        },
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: Some(false),
            can_route_cross_project: Some(true),
            has_active_own_slot_task: None,
            mode: UnsteeredIntakeMode::ClassifyViaAuxiliaryModel,
        },
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: Some(false),
            can_route_cross_project: Some(false),
            has_active_own_slot_task: Some(true),
            mode: UnsteeredIntakeMode::ClassifyViaAuxiliaryModel,
        },
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: Some(false),
            can_route_cross_project: Some(false),
            has_active_own_slot_task: Some(false),
            mode: UnsteeredIntakeMode::DirectLocalDispatch,
        },
    ];

    let dispatch = match steer_tid {
        Some(task_id) => ChatIntakeDispatchKind::SteerTask { task_id },
        None => {
            let can_route_cross_project = crate::fsm::lookup_scope_visibility(
                ha_types::ConsoleAgentRole::from_agent_key(validated.agent.canonical.as_str()),
            )
            .can_route_cross_project;
            let own_slot_steerable_count = ctx
                .agent_live_tasks
                .iter()
                .filter(|t| {
                    effective_runtime_slot(t) == validated.agent.canonical.as_str()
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

            match matched.mode {
                UnsteeredIntakeMode::DirectLocalDispatch => ChatIntakeDispatchKind::DirectLocalDispatch {
                    title: ha_types::PENDING_REQUIREMENT_TITLE.to_string(),
                },
                UnsteeredIntakeMode::ClassifyViaAuxiliaryModel => {
                    ChatIntakeDispatchKind::ClassifyNewOrSteer
                }
            }
        }
    };

    Ok(AdmittedChatIntakeRoute {
        agent: validated.agent,
        chosen_provider: validated.chosen_provider,
        delivery_event_id: validated.delivery_event_id,
        preemption,
        dispatch,
    })
}

/// Compile-time wired S6 chat intake routing chip (`S6ChatIntakeRoute`).
#[compile_chips(typed)]
pub fn s6_chat_intake_route<'a>(
) -> impl CompositeChip<ChatIntakeContext, ChatIntakeRouteRequest<'a>, AdmittedChatIntakeRoute> {
    StaticChain::bind_chips(
        "S6ChatIntakeRoute",
        "chat_intake_route_request",
        "admitted_chat_intake_route",
        [
            Chip::new(
                "ValidateChatIntakeInput",
                "chat_intake_route_request",
                "validated_chat_intake",
                Effect::Pure,
                validate_chat_intake_input,
            ),
            Chip::new(
                "AdjudicateChatIntakeDispatch",
                "validated_chat_intake",
                "admitted_chat_intake_route",
                Effect::Pure,
                adjudicate_chat_intake_dispatch,
            ),
        ],
    )
}
