use super::*;

    use ha_types::{
        default_explicit_agent_for_project, default_implicit_agent_for_project, TaskStage,
        TaskStatus, DEFAULT_CEO_AGENT_KEY,
    };

    fn sample_task(project_id: &str, agent_key: &str, status: TaskStatus) -> TaskSnapshot {
        let stage = if status == TaskStatus::Succeeded {
            TaskStage::Closed
        } else {
            TaskStage::Executing
        };
        serde_json::from_value(serde_json::json!({
            "taskId": "task-s6-0001",
            "title": "S6 test task",
            "directive": "Execute task",
            "projectId": project_id,
            "creatorId": default_explicit_agent_for_project(project_id),
            "agentKey": agent_key,
            "currentOwner": agent_key,
            "ownerEpoch": 1,
            "taskCategory": "standard",
            "taskKind": "debug",
            "status": status,
            "stage": stage,
            "turnCount": 1,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z"
        }))
        .unwrap()
    }

    fn run_triage_test(
        task: &TaskSnapshot,
        kind: ApprovalKind,
        requested_by: &str,
        options: &[String],
        capability: Option<BlockedCapability>,
        agent_only: bool,
        raw_approver: &str,
        chain_override: Option<Result<EscalationChainFacts, String>>,
    ) -> Result<AdmittedEscalationTriage, String> {
        let proj = task.project_id.as_deref().unwrap_or("proj-a");
        let explicit = default_explicit_agent_for_project(proj);
        let resolved_chain = chain_override.unwrap_or_else(|| {
            Ok(EscalationChainFacts {
                chain: vec![requested_by.into(), explicit.clone(), "human".into()],
                origin_initiator: explicit,
                raw_approver: raw_approver.into(),
            })
        });
        let ctx = EscalationTriageContext {
            task,
            resolved_chain,
            approval_id: "apr-test0001",
            created_at: "2026-12-15T00:00:00Z",
        };
        let req = EscalationTriageRequest {
            kind,
            reason: "Need explicit decision",
            options,
            requested_by,
            multi_select: false,
            capability,
            agent_only,
        };
        s6_escalation_triage().run(&ctx, req)
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s6_chips() {
        let triage_insp = s6_escalation_triage().inspect();
        assert_eq!(
            triage_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "ValidateEscalationTransition",
                "ResolveApproverAndOptions",
                "BuildPendingApprovalPlan",
            ]
        );
        pipeline_runtime::graph_topology(&triage_insp.graph).unwrap();
        assert_eq!(triage_insp.graph.id, "S6EscalationTriage");

        let inbox_insp = s6_inbox_intake().inspect();
        assert_eq!(
            inbox_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["ValidateInboxTarget", "AdjudicateInboxIntake"]
        );
        pipeline_runtime::graph_topology(&inbox_insp.graph).unwrap();
        assert_eq!(inbox_insp.graph.id, "S6InboxIntake");
    }

    #[test]
    fn implicit_agent_never_requires_human_without_human_only_capability() {
        let imp = default_implicit_agent_for_project("proj-a");
        let exp = default_explicit_agent_for_project("proj-a");
        let task = sample_task("proj-a", &imp, TaskStatus::Running);

        for (kind, agent_only, raw_approver) in [
            (ApprovalKind::Permission, false, exp.as_str()),
            (ApprovalKind::Feedback, false, exp.as_str()),
            (ApprovalKind::Feedback, true, exp.as_str()),
            (ApprovalKind::Feedback, true, "human"),
        ] {
            let admitted = run_triage_test(&task, kind, &imp, &vec![], None, agent_only, raw_approver, None)
                .unwrap();
            assert!(!admitted.requires_human, "implicit agent must not escalate to human");
            assert!(!admitted.approval.requires_human);
            assert_eq!(admitted.current_approver, exp);
            assert_eq!(admitted.event_kind, "task.blocked");
            assert!(admitted.notify_internal_approver);
            assert!(!admitted.notify_human_permission_owner);
            assert!(
                admitted.normalized_options.is_empty(),
                "zero fabricated default options allowed"
            );
        }
    }

    #[test]
    fn explicit_ask_user_vs_ask_agent_and_zero_fabricated_options() {
        let exp = default_explicit_agent_for_project("proj-a");
        let task = sample_task("proj-a", &exp, TaskStatus::Running);

        // Explicit ask.user (agent_only=false) -> human + task.waiting + pass-through options only
        let ask_user = run_triage_test(&task, ApprovalKind::Feedback, &exp, &vec!["  Proceed  ".into(), "".into(), "Proceed".into(), "Abort".into()], None, false, "human", None)
            .unwrap();
        assert!(ask_user.requires_human);
        assert_eq!(ask_user.current_approver, "human");
        assert_eq!(ask_user.event_kind, "task.waiting");
        assert!(!ask_user.notify_internal_approver);
        assert_eq!(ask_user.normalized_options, vec!["Proceed", "Abort"]);

        // Explicit ask.user with empty options must keep empty options (zero fabrication)
        let ask_user_no_opts = run_triage_test(&task, ApprovalKind::Feedback, &exp, &vec!["  ".into()], None, false, "human", None)
            .unwrap();
        assert!(ask_user_no_opts.normalized_options.is_empty());

        // Explicit ask.agent (agent_only=true) -> global:ceo, requires_human = false
        let ask_agent = run_triage_test(&task, ApprovalKind::Feedback, &exp, &vec![], None, true, "human", None)
            .unwrap();
        assert!(!ask_agent.requires_human);
        assert_eq!(ask_agent.current_approver, DEFAULT_CEO_AGENT_KEY);
        assert_eq!(ask_agent.event_kind, "task.blocked");
        assert!(ask_agent.notify_internal_approver);
    }

    #[test]
    fn capability_escalation_routes_directly_to_human_even_for_implicit() {
        let imp = default_implicit_agent_for_project("proj-a");
        let exp = default_explicit_agent_for_project("proj-a");
        let task = sample_task("proj-a", &imp, TaskStatus::Running);

        let admitted = run_triage_test(&task, ApprovalKind::Permission, &imp, &vec![], Some(BlockedCapability::BulkDelete), false, &exp, None)
            .unwrap();
        assert!(admitted.requires_human);
        assert_eq!(admitted.current_approver, "human");
        assert_eq!(admitted.event_kind, "task.blocked");
        assert_eq!(
            admitted.approval.blocked_capability,
            Some(BlockedCapability::BulkDelete)
        );
        assert!(!admitted.notify_internal_approver);
        assert!(!admitted.notify_human_permission_owner);
    }

    #[test]
    fn closed_task_and_missing_responsibility_facts_fail_closed() {
        let exp = default_explicit_agent_for_project("proj-a");
        let closed_task = sample_task("proj-a", &exp, TaskStatus::Succeeded);
        let closed_err = run_triage_test(
            &closed_task,
            ApprovalKind::Feedback,
            &exp,
            &[],
            None,
            false,
            "human",
            Some(Err("should not reach step 2".into())),
        )
        .unwrap_err();
        assert!(!closed_err.contains("should not reach step 2"), "{closed_err}");

        let running_task = sample_task("proj-a", &exp, TaskStatus::Running);
        let missing_chain_err = run_triage_test(
            &running_task,
            ApprovalKind::Feedback,
            &exp,
            &[],
            None,
            false,
            "human",
            Some(Err("缺少持久化责任归属事实".into())),
        )
        .unwrap_err();
        assert!(
            missing_chain_err.contains("缺少持久化责任归属事实"),
            "{missing_chain_err}"
        );
    }

    #[test]
    fn inbox_intake_chip_adjudicates_dedupe_priority_and_rejects_invalid_targets() {
        let new_item = s6_inbox_intake()
            .run(
                &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
                InboxIntakeRequest {
                    target_agent_key: Box::new(" proj-a:explicit ".into()),
                    project_id: Some(Box::new(" proj-a ".into())),
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: Box::new(" Triage approval ".into()),
                    summary: Box::new(" details ".into()),
                    source: Box::new(" escalation ".into()),
                    dedupe_key: Some(Box::new(" apr:1 ".into())),
                    ref_task_id: Some(Box::new(" task-1 ".into())),
                    ref_ticket_id: None,
                    existing_active_match: None,
                },
            )
            .unwrap();
        assert_eq!(new_item.action, InboxIntakeAction::CreateNew);
        assert_eq!(new_item.target_agent_key, "proj-a:explicit");
        assert_eq!(new_item.dedupe_key.as_deref(), Some("apr:1"));

        // Active match with lower existing priority -> upgrade priority
        let upgrade = s6_inbox_intake()
            .run(
                &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
                InboxIntakeRequest {
                    target_agent_key: Box::new("proj-a:explicit".into()),
                    project_id: Some(Box::new("proj-a".into())),
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: Box::new("Triage approval".into()),
                    summary: Box::new("urgent".into()),
                    source: Box::new("escalation".into()),
                    dedupe_key: Some(Box::new("apr:1".into())),
                    ref_task_id: None,
                    ref_ticket_id: None,
                    existing_active_match: Some(ExistingInboxMatch {
                        item_id: "ibx-1".into(),
                        status: InboxItemStatus::Queued,
                        priority: InboxPriority::P2,
                    }),
                },
            )
            .unwrap();
        assert_eq!(
            upgrade.action,
            InboxIntakeAction::UpdateExistingActive {
                existing_id: "ibx-1".into(),
                upgrade_priority: true,
            }
        );

        // Terminal match does NOT trigger update -> creates new
        let after_done = s6_inbox_intake()
            .run(
                &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
                InboxIntakeRequest {
                    target_agent_key: Box::new("proj-a:explicit".into()),
                    project_id: Some(Box::new("proj-a".into())),
                    category: InboxCategory::Task,
                    priority: InboxPriority::P1,
                    title: Box::new("New cycle".into()),
                    summary: Box::new("fresh".into()),
                    source: Box::new("swarm".into()),
                    dedupe_key: Some(Box::new("apr:1".into())),
                    ref_task_id: None,
                    ref_ticket_id: None,
                    existing_active_match: Some(ExistingInboxMatch {
                        item_id: "ibx-done".into(),
                        status: InboxItemStatus::Done,
                        priority: InboxPriority::P0,
                    }),
                },
            )
            .unwrap();
        assert_eq!(after_done.action, InboxIntakeAction::CreateNew);

        // Human target rejected fail-closed
        let human_err = s6_inbox_intake()
            .run(
                &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
                InboxIntakeRequest {
                    target_agent_key: Box::new("human".into()),
                    project_id: None,
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: Box::new("Invalid".into()),
                    summary: Box::new("human belongs in PendingApproval".into()),
                    source: Box::new("escalation".into()),
                    dedupe_key: None,
                    ref_task_id: None,
                    ref_ticket_id: None,
                    existing_active_match: None,
                },
            )
            .unwrap_err();
        assert!(human_err.contains("not human"), "{human_err}");
    }

    #[test]
    fn chat_intake_route_chip_wiring_and_dispatch_decisions() {
        let insp = s6_chat_intake_route().inspect();
        assert_eq!(insp.graph.id, "S6ChatIntakeRoute");
        assert_eq!(
            insp.execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateChatIntakeInput", "AdjudicateChatIntakeDispatch"]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();

        let exp = default_explicit_agent_for_project("proj-a");
        let imp = default_implicit_agent_for_project("proj-a");

        let empty_ctx = ChatIntakeContext::default();
        let exp_str = exp.as_str();
        let base_req = |text: &'static str| ChatIntakeRouteRequest {
            text,
            raw_agent_key: Some(exp_str),
            provider_id: Some("  prov-1 "),
            delivery_event_id: Some("  ev-1 "),
        };

        // 1. Slash command parsing & busy /compact rejection
        let slash_new = s6_chat_intake_route()
            .run(&empty_ctx, base_req("/new  新会话 "))
            .unwrap();
        assert_eq!(
            slash_new.dispatch,
            ChatIntakeDispatchKind::SlashCommand {
                kind: ChatSlashCommandKind::New,
                command: "new".into(),
                args: "新会话".into(),
            }
        );
        assert_eq!(slash_new.chosen_provider.as_deref(), Some("prov-1"));
        assert_eq!(slash_new.delivery_event_id.as_deref(), Some("ev-1"));

        // Unix filesystem path is NOT mistaken for a slash command, and idle project Explicit
        // short-circuits directly to DirectLocalDispatch via CHAT_INTAKE_UNSTEERED_ROUTE_TABLE.
        let unix_path = s6_chat_intake_route()
            .run(&empty_ctx, base_req("/Volumes/extension/code/humanagent"))
            .unwrap();
        assert_eq!(
            unix_path.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            }
        );
        // Cross-project CEO now routes deterministically via DirectLocalDispatch for real providers.
        let ceo_idle = s6_chat_intake_route()
            .run(
                &empty_ctx,
                ChatIntakeRouteRequest {
                    raw_agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY),
                    ..base_req("/Volumes/extension/code/humanagent")
                },
            )
            .unwrap();
        assert_eq!(
            ceo_idle.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            }
        );

        // /compact rejected when an active human-origin Explicit turn is running
        let mut active_human = sample_task("proj-a", &exp, TaskStatus::Running);
        active_human.last_input_is_human_origin = true;
        let compact_busy = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![active_human.clone()],
                    ..Default::default()
                },
                base_req("/compact"),
            )
            .unwrap_err();
        assert!(compact_busy.contains("/compact"), "{compact_busy}");

        // 2. Control-plane preemption: background turn yields (PreemptActiveBackground),
        //    so even mode="queue" does NOT enqueue behind a background turn; whereas human turn serializes.
        let mut active_bg = sample_task("proj-a", &exp, TaskStatus::Running);
        active_bg.task_id = "task-bg".into();
        active_bg.last_input_is_human_origin = false;
        let mut active_imp = sample_task("proj-a", &imp, TaskStatus::Running);
        active_imp.task_id = "task-imp".into();
        active_imp.current_owner = Some(exp.clone());
        active_imp.last_input_is_human_origin = true;

        let preempted = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![active_bg, active_imp.clone()],
                    agent_live_tasks: vec![active_imp],
                    mode: Some("queue".into()),
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    raw_agent_key: Some("proj-a:interaction"),
                    ..base_req("立即处理")
                },
            )
            .unwrap();
        assert_eq!(preempted.agent.canonical, "proj-a:explicit");
        assert_eq!(
            preempted.preemption,
            ChatPreemptionDisposition::PreemptActiveBackground
        );
        assert_eq!(
            preempted.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            }
        );

        let queued = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![active_human.clone()],
                    mode: Some("queue".into()),
                    ..Default::default()
                },
                base_req("排队任务"),
            )
            .unwrap();
        assert_eq!(queued.preemption, ChatPreemptionDisposition::SerializeWait);
        assert_eq!(
            queued.dispatch,
            ChatIntakeDispatchKind::Enqueue { task_id: None }
        );

        // 3. Waiting-on-human resumption & Permission rejection
        let mut waiting_human = sample_task("proj-a", &exp, TaskStatus::Waiting);
        waiting_human.task_id = "task-wait".into();
        waiting_human.pending_approval = Some(PendingApproval {
            approval_id: "apr-1".into(),
            kind: ApprovalKind::Feedback,
            reason: "Proceed?".into(),
            requested_by: exp.clone(),
            origin_initiator: exp.clone(),
            current_approver: "human".into(),
            escalation_chain: vec![exp.clone(), "human".into()],
            requires_human: true,
            blocked_capability: None,
            created_at: "2026-12-15T00:00:00Z".into(),
        });
        let resumed = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    target_task: Some(waiting_human.clone()),
                    target_task_id: Some("task-wait".into()),
                    target_task_belongs_to_agent_project: true,
                    ..Default::default()
                },
                base_req("继续"),
            )
            .unwrap();
        assert_eq!(
            resumed.dispatch,
            ChatIntakeDispatchKind::ResumeWaiting {
                waiting_task_id: "task-wait".into()
            }
        );

        let mut waiting_perm = waiting_human;
        waiting_perm.pending_approval.as_mut().unwrap().kind = ApprovalKind::Permission;
        let perm_err = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    target_task: Some(waiting_perm),
                    target_task_id: Some("task-wait".into()),
                    target_task_belongs_to_agent_project: true,
                    ..Default::default()
                },
                base_req("批准"),
            )
            .unwrap_err();
        assert!(perm_err.contains("权限申请"), "{perm_err}");

        // 4. Active-task steer & replay cutoff bypass
        let steered = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    agent_live_tasks: vec![active_human],
                    mode: Some("steer".into()),
                    ..Default::default()
                },
                base_req("调整方案"),
            )
            .unwrap();
        assert_eq!(
            steered.dispatch,
            ChatIntakeDispatchKind::SteerTask {
                task_id: "task-s6-0001".into()
            }
        );

        let replay_explicit = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    is_replay_cutoff: true,
                    ..Default::default()
                },
                base_req("/clear"),
            )
            .unwrap();
        assert_eq!(
            replay_explicit.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            }
        );

        let replay_ceo = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    is_replay_cutoff: true,
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    raw_agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY),
                    ..base_req("梳理全局项目进度")
                },
            )
            .unwrap();
        assert_eq!(
            replay_ceo.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            }
        );

        // 5. Internal role (:implicit) rejected at chat intake boundary
        let bad_agent = s6_chat_intake_route()
            .run(
                &empty_ctx,
                ChatIntakeRouteRequest {
                    raw_agent_key: Some(imp.as_str()),
                    ..base_req("hi")
                },
            )
            .unwrap_err();
        assert!(bad_agent.contains("角色入口红线"), "{bad_agent}");
    }

    #[test]
    fn chat_intake_route_rejects_cross_session_explicit_and_tech_master_targets() {
        let proj = "proj-iso";
        let exp = format!("{proj}:explicit");
        let imp = format!("{proj}:implicit");
        let tm = format!("{proj}:tech_master");

        let make_waiting = |task_id: &str, agent_key: &str| {
            let mut snap = sample_task(proj, agent_key, TaskStatus::Waiting);
            snap.task_id = task_id.into();
            snap.pending_approval = Some(PendingApproval {
                approval_id: format!("apr-{task_id}"),
                kind: ApprovalKind::Feedback,
                reason: "Need confirmation".into(),
                requested_by: agent_key.into(),
                origin_initiator: agent_key.into(),
                current_approver: "human".into(),
                escalation_chain: vec![agent_key.into(), "human".into()],
                requires_human: true,
                blocked_capability: None,
                created_at: "2026-12-20T00:00:00Z".into(),
            });
            snap
        };

        let tm_waiting = make_waiting("task-tm-wait", &tm);
        let exp_waiting = make_waiting("task-exp-wait", &exp);
        let imp_waiting = make_waiting("task-imp-wait", &imp);
        let tm_running = {
            let mut s = sample_task(proj, &tm, TaskStatus::Running);
            s.task_id = "task-tm-run".into();
            s
        };

        // 1. Explicit MUST NOT resume or steer a TechMaster direct session task in the same project.
        assert!(
            s6_chat_intake_route()
                .run(
                    &ChatIntakeContext {
                        target_task: Some(tm_waiting.clone()),
                        target_task_id: Some(tm_waiting.task_id.clone()),
                        target_task_belongs_to_agent_project: true,
                        ..Default::default()
                    },
                    ChatIntakeRouteRequest {
                        text: "reply from explicit",
                        raw_agent_key: Some(&exp),
                        provider_id: None,
                        delivery_event_id: None,
                    },
                )
                .is_err(),
            "explicit MUST be rejected when targeting tech_master waiting task"
        );
        assert!(
            s6_chat_intake_route()
                .run(
                    &ChatIntakeContext {
                        target_task: Some(tm_running.clone()),
                        target_task_id: Some(tm_running.task_id.clone()),
                        target_task_belongs_to_agent_project: true,
                        mode: Some("steer".into()),
                        ..Default::default()
                    },
                    ChatIntakeRouteRequest {
                        text: "steer from explicit",
                        raw_agent_key: Some(&exp),
                        provider_id: None,
                        delivery_event_id: None,
                    },
                )
                .is_err(),
            "explicit MUST be rejected when steering tech_master running task"
        );

        // 2. TechMaster MUST NOT resume explicit or implicit tasks in the same project.
        for foreign in [&exp_waiting, &imp_waiting] {
            assert!(
                s6_chat_intake_route()
                    .run(
                        &ChatIntakeContext {
                            target_task: Some(foreign.clone()),
                            target_task_id: Some(foreign.task_id.clone()),
                            target_task_belongs_to_agent_project: true,
                            ..Default::default()
                        },
                        ChatIntakeRouteRequest {
                            text: "reply from tech_master",
                            raw_agent_key: Some(&tm),
                            provider_id: None,
                            delivery_event_id: None,
                        },
                    )
                    .is_err(),
                "tech_master MUST be rejected when targeting foreign task {}",
                foreign.task_id
            );
        }

        // 3. Same-lane targets MUST continue to work.
        let exp_imp_resumed = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    target_task: Some(imp_waiting.clone()),
                    target_task_id: Some(imp_waiting.task_id.clone()),
                    target_task_belongs_to_agent_project: true,
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "continue implicit",
                    raw_agent_key: Some(&exp),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("explicit resuming implicit waiting task must succeed");
        assert_eq!(
            exp_imp_resumed.dispatch,
            ChatIntakeDispatchKind::ResumeWaiting {
                waiting_task_id: imp_waiting.task_id.clone()
            }
        );

        let tm_own_resumed = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    target_task: Some(tm_waiting.clone()),
                    target_task_id: Some(tm_waiting.task_id.clone()),
                    target_task_belongs_to_agent_project: true,
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "continue tech_master",
                    raw_agent_key: Some(&tm),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("tech_master resuming its own waiting task must succeed");
        assert_eq!(
            tm_own_resumed.dispatch,
            ChatIntakeDispatchKind::ResumeWaiting {
                waiting_task_id: tm_waiting.task_id.clone()
            }
        );

        // 4. TechMaster shadow child (agent_key = :implicit, ancestor owner = :tech_master):
        //    explicit MUST be rejected, while tech_master MUST be allowed.
        let tm_shadow_wait = make_waiting("task-tm-shadow-wait", &imp);
        assert!(
            s6_chat_intake_route()
                .run(
                    &ChatIntakeContext {
                        target_task: Some(tm_shadow_wait.clone()),
                        target_task_id: Some(tm_shadow_wait.task_id.clone()),
                        target_task_belongs_to_agent_project: true,
                        target_isolated_direct_session_owner: Some(tm.clone()),
                        ..Default::default()
                    },
                    ChatIntakeRouteRequest {
                        text: "hijack shadow from explicit",
                        raw_agent_key: Some(&exp),
                        provider_id: None,
                        delivery_event_id: None,
                    },
                )
                .is_err(),
            "explicit MUST be rejected when targeting tech_master shadow child"
        );
        let tm_shadow_resumed = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    target_task: Some(tm_shadow_wait.clone()),
                    target_task_id: Some(tm_shadow_wait.task_id.clone()),
                    target_task_belongs_to_agent_project: true,
                    target_isolated_direct_session_owner: Some(tm.clone()),
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "continue own shadow child",
                    raw_agent_key: Some(&tm),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .expect("tech_master resuming its own shadow child must succeed");
        assert_eq!(
            tm_shadow_resumed.dispatch,
            ChatIntakeDispatchKind::ResumeWaiting {
                waiting_task_id: tm_shadow_wait.task_id.clone()
            }
        );
    }

    #[test]
    fn s6_intake_concurrency_admission_covers_all_table_rows() {
        for has_active in [false, true] {
            for is_steer in [false, true] {
                assert_eq!(
                    evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                        is_slash_or_replay: true,
                        has_same_agent_active_intake: has_active,
                        requested_mode_is_steer: is_steer,
                    })
                    .unwrap(),
                    IntakeConcurrencyAction::AllowWithoutIntakeSlot
                );
            }
        }
        assert_eq!(
            evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                is_slash_or_replay: false,
                has_same_agent_active_intake: false,
                requested_mode_is_steer: false,
            })
            .unwrap(),
            IntakeConcurrencyAction::AcquireExclusiveIntakeSlot
        );
        assert_eq!(
            evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                is_slash_or_replay: false,
                has_same_agent_active_intake: true,
                requested_mode_is_steer: true,
            })
            .unwrap(),
            IntakeConcurrencyAction::SupersedeExistingIntakesAndAcquire
        );
        assert_eq!(
            evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                is_slash_or_replay: false,
                has_same_agent_active_intake: true,
                requested_mode_is_steer: false,
            })
            .unwrap(),
            IntakeConcurrencyAction::EnqueueFifoBehindActiveIntake
        );
    }

    #[test]
    fn approval_resolution_disposition_table_is_complete_and_unambiguous_over_all_96_states() {
        let insp = s6_approval_resolution_plan().inspect();
        assert_eq!(
            insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "L0FsmGuard",
                "AdjudicateApprovalDisposition",
                "SynthesizeApprovalExecutionPlan",
            ]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
        assert_eq!(std::mem::size_of::<ApprovalResolutionRequest>(), 8);

        let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
        for verb in [
            ApprovalDecisionVerb::Escalate,
            ApprovalDecisionVerb::Reject,
            ApprovalDecisionVerb::Approve,
        ] {
            for is_agent in [false, true] {
                for is_perm in [false, true] {
                    for has_cap in [false, true] {
                        for is_human in [false, true] {
                            for is_fake in [false, true] {
                                let matched = appsdk_table_engine::find_rule(
                                    APPROVAL_RESOLUTION_DISPOSITION_TABLE,
                                    |r| {
                                        r.verb == verb
                                            && m_opt(r.is_agent_channel, is_agent)
                                            && m_opt(r.is_permission_approval, is_perm)
                                            && m_opt(r.has_blocked_capability, has_cap)
                                            && m_opt(r.is_human_authority, is_human)
                                            && m_opt(r.is_fake_provider, is_fake)
                                    },
                                )
                                .expect("APPROVAL_RESOLUTION_DISPOSITION_TABLE must have zero ambiguity");
                                assert!(
                                    matched.is_some(),
                                    "missing disposition rule for ({verb:?}, agent={is_agent}, perm={is_perm}, cap={has_cap}, human={is_human}, fake={is_fake})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn busy_default_submit_routes_to_classify_for_supplement_instead_of_bypassing_to_steer() {
        let proj = "proj-supp";
        let exp = format!("{proj}:explicit");
        let mut active_human = sample_task(proj, &exp, TaskStatus::Running);
        active_human.task_id = "task-s6-0001".into();

        let admitted = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    agent_live_tasks: vec![active_human.clone()],
                    mode: None,
                    target_task_id: Some("task-s6-0001".into()),
                    target_task: Some(active_human),
                    target_task_belongs_to_agent_project: true,
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    text: "补充：它有一个后台模式",
                    raw_agent_key: Some(&exp),
                    provider_id: None,
                    delivery_event_id: None,
                },
            )
            .unwrap();
        assert_eq!(
            admitted.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            },
            "real-provider unsteered submit must route deterministically via DirectLocalDispatch without LLM classification"
        );

        // Exhaustive matrix over (is_replay_cutoff, explicit_steer_mode, has_target_task_id, has_live_own_slot_task).
        for is_replay_cutoff in [false, true] {
            for explicit_steer_mode in [false, true] {
                for has_target_task_id in [false, true] {
                    for has_live_own_slot_task in [false, true] {
                        let mut live_snap = sample_task(proj, &exp, TaskStatus::Running);
                        live_snap.task_id = "task-live-slot".into();
                        let mut target_snap = sample_task(proj, &exp, TaskStatus::Running);
                        target_snap.task_id = "task-target".into();
                        let routed = s6_chat_intake_route()
                            .run(
                                &ChatIntakeContext {
                                    is_replay_cutoff,
                                    mode: explicit_steer_mode.then(|| "steer".to_string()),
                                    agent_live_tasks: if has_live_own_slot_task {
                                        vec![live_snap]
                                    } else {
                                        Vec::new()
                                    },
                                    target_task_id: has_target_task_id
                                        .then(|| "task-target".to_string()),
                                    target_task: has_target_task_id.then_some(target_snap),
                                    target_task_belongs_to_agent_project: has_target_task_id,
                                    ..Default::default()
                                },
                                ChatIntakeRouteRequest {
                                    text: "补充或转向测试",
                                    raw_agent_key: Some(&exp),
                                    provider_id: None,
                                    delivery_event_id: None,
                                },
                            )
                            .unwrap();
                        let expected = if is_replay_cutoff || !explicit_steer_mode {
                            ChatIntakeDispatchKind::DirectLocalDispatch {
                                title: ha_types::PENDING_REQUIREMENT_TITLE.into(),
                            }
                        } else if has_target_task_id {
                            ChatIntakeDispatchKind::SteerTask {
                                task_id: "task-target".into(),
                            }
                        } else if has_live_own_slot_task {
                            ChatIntakeDispatchKind::SteerTask {
                                task_id: "task-live-slot".into(),
                            }
                        } else {
                            ChatIntakeDispatchKind::DirectLocalDispatch {
                                title: ha_types::PENDING_REQUIREMENT_TITLE.into(),
                            }
                        };
                        assert_eq!(
                            routed.dispatch, expected,
                            "matrix mismatch for replay={is_replay_cutoff}, steer={explicit_steer_mode}, target={has_target_task_id}, live={has_live_own_slot_task}"
                        );
                    }
                }
            }
        }
    }
