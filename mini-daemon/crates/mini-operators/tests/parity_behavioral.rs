use mini_config::{
    BoardLane, SwarmBoardFilter, SwarmBoardScope, SwarmCompletionRouteAction,
    SwarmModelSwitchAction, TaskStage, TaskStatus, TicketBindingAction, TicketBindingSource,
    TicketEvent, TicketStatus, BOARD_LANE_TABLE, BOARD_MESSAGE_KIND_TABLE,
    RESOURCE_OP_DISPATCH_TABLE, RESOURCE_QUERY_DISPATCH_TABLE, STATUS_GROUP_MATCH_TABLE,
    TASK_JOURNAL_EVENT_TABLE, TICKET_BINDING_POLICY_TABLE,
};
use mini_operators::*;
use pipeline_runtime::ontology::CompositeChip;
use pipeline_runtime::operators::timer::CircuitState;

#[test]
fn journal_fold_chip_folds_legacy_events_and_preserves_terminal_until_reopen() {
    let created = fold_journal_event_to_status(
        &DEFAULT_JOURNAL_FOLD_POLICY,
        "task.created",
        TaskStatus::Created,
        TaskStage::Dispatching,
        0,
    )
    .expect("task.created");
    assert_eq!(created.next_status, TaskStatus::Created);
    assert!(!created.lease_bumped);
    assert!(created.known_event);

    let started = fold_journal_event_to_status(
        &DEFAULT_JOURNAL_FOLD_POLICY,
        "task.started",
        TaskStatus::Queued,
        TaskStage::Dispatching,
        1,
    )
    .expect("task.started");
    assert_eq!(started.next_status, TaskStatus::Running);
    assert_eq!(started.next_stage, TaskStage::Executing);
    assert!(started.lease_bumped);
    assert_eq!(started.next_epoch, 2);

    let completed = fold_journal_event_to_status(
        &DEFAULT_JOURNAL_FOLD_POLICY,
        "task.completed",
        TaskStatus::Running,
        TaskStage::Executing,
        2,
    )
    .expect("task.completed");
    assert_eq!(completed.next_status, TaskStatus::Succeeded);
    assert!(completed.updates_checkpoint);

    let stale_after_done = fold_journal_event_to_status(
        &DEFAULT_JOURNAL_FOLD_POLICY,
        "turn.started",
        TaskStatus::Succeeded,
        TaskStage::Closed,
        2,
    )
    .expect("terminal preserved");
    assert_eq!(stale_after_done.next_status, TaskStatus::Succeeded);

    let reopened = fold_journal_event_to_status(
        &DEFAULT_JOURNAL_FOLD_POLICY,
        "task.reopened",
        TaskStatus::Succeeded,
        TaskStage::Closed,
        2,
    )
    .expect("reopen");
    assert_eq!(reopened.next_status, TaskStatus::Queued);

    let unknown = fold_journal_event_to_status(
        &DEFAULT_JOURNAL_FOLD_POLICY,
        "future.custom_event",
        TaskStatus::Running,
        TaskStage::Executing,
        3,
    )
    .expect("unknown event tolerated");
    assert!(!unknown.known_event);
    assert_eq!(unknown.next_status, TaskStatus::Running);
    assert_eq!(unknown.next_epoch, 3);

    for rule in TASK_JOURNAL_EVENT_TABLE {
        let out = fold_journal_event_to_status(
            &DEFAULT_JOURNAL_FOLD_POLICY,
            rule.kind,
            TaskStatus::Queued,
            TaskStage::Dispatching,
            1,
        )
        .expect("table row folds cleanly");
        assert!(out.known_event);
    }
}

#[test]
fn provider_route_chip_fails_over_and_reports_exhaustion() {
    let candidates = [
        ProviderCandidate {
            provider_id: "primary",
            model: "m1",
            enabled: true,
            breaker_phase: CircuitState::Open,
            failure_streak: 4,
        },
        ProviderCandidate {
            provider_id: "backup-disabled",
            model: "m2",
            enabled: false,
            breaker_phase: CircuitState::Closed,
            failure_streak: 0,
        },
        ProviderCandidate {
            provider_id: "backup-half-open",
            model: "m3",
            enabled: true,
            breaker_phase: CircuitState::HalfOpen,
            failure_streak: 1,
        },
    ];
    let picked = select_provider_route(&DEFAULT_PROVIDER_ROUTE_POLICY, &candidates, 0, 2)
        .expect("fallback route");
    assert_eq!(picked.provider_id, "backup-half-open");
    assert_eq!(picked.model, "m3");
    assert_eq!(picked.selected_index, 2);
    assert!(picked.is_fallback);
    assert_eq!(picked.remaining_healthy, 1);

    let strict_policy = ProviderRoutePolicy {
        allow_half_open_probe: false,
        ..DEFAULT_PROVIDER_ROUTE_POLICY
    };
    let err = select_provider_route(&strict_policy, &candidates, 0, 2);
    assert_eq!(err.unwrap_err(), "PROVIDER_POOL_EXHAUSTED");
}

#[test]
fn turn_loop_step_chip_emits_all_7_control_words() {
    let chip = turn_loop_step_chip();
    let base = TurnLoopStepRequest {
        context_window_tokens: 100_000,
        used_tokens: 20_000,
        requested_output_tokens: 4_096,
        prev_prefix_bytes: 1_024,
        curr_prefix_bytes: 1_024,
        attempt: 1,
        transient_error: false,
        dynamic_tail_only: true,
        stop_requested: false,
        ask_user_called: false,
        turn_end_called: false,
        has_pending_tool_calls: false,
    };

    assert_eq!(
        chip.run(&DEFAULT_TURN_LOOP_STEP_POLICY, base).unwrap().action,
        TurnLoopAction::CallModel
    );
    assert_eq!(
        chip.run(
            &DEFAULT_TURN_LOOP_STEP_POLICY,
            TurnLoopStepRequest { has_pending_tool_calls: true, ..base }
        )
        .unwrap()
        .action,
        TurnLoopAction::ExecuteTools
    );
    assert_eq!(
        chip.run(
            &DEFAULT_TURN_LOOP_STEP_POLICY,
            TurnLoopStepRequest { turn_end_called: true, ..base }
        )
        .unwrap()
        .action,
        TurnLoopAction::CompleteTurn
    );
    assert_eq!(
        chip.run(
            &DEFAULT_TURN_LOOP_STEP_POLICY,
            TurnLoopStepRequest { ask_user_called: true, ..base }
        )
        .unwrap()
        .action,
        TurnLoopAction::AwaitHuman
    );
    assert_eq!(
        chip.run(
            &DEFAULT_TURN_LOOP_STEP_POLICY,
            TurnLoopStepRequest { used_tokens: 85_000, ..base }
        )
        .unwrap()
        .action,
        TurnLoopAction::CompactCheckpoint
    );
    assert_eq!(
        chip.run(
            &DEFAULT_TURN_LOOP_STEP_POLICY,
            TurnLoopStepRequest { transient_error: true, attempt: 2, ..base }
        )
        .unwrap()
        .action,
        TurnLoopAction::YieldRetry
    );
    assert_eq!(
        chip.run(
            &DEFAULT_TURN_LOOP_STEP_POLICY,
            TurnLoopStepRequest { transient_error: true, attempt: 11, ..base }
        )
        .unwrap()
        .action,
        TurnLoopAction::AbortStopped
    );
    assert_eq!(
        chip.run(
            &DEFAULT_TURN_LOOP_STEP_POLICY,
            TurnLoopStepRequest { stop_requested: true, ..base }
        )
        .unwrap()
        .action,
        TurnLoopAction::AbortStopped
    );
}

#[test]
fn review_gate_decouples_delivery_acceptance_from_turn_end() {
    let turn_end_only = adjudicate_engineering_delivery_acceptance(
        &DEFAULT_REVIEW_GATE_POLICY,
        ReviewGateRequest {
            turn_ended: true,
            has_review_receipt: false,
            receipt_verdict_passed: false,
            current_delivery_version: 2,
            reviewed_delivery_version: 0,
            has_open_blockers: false,
        },
    )
    .expect("missing receipt verdict");
    assert!(!turn_end_only.accepted);
    assert!(!turn_end_only.auto_closed_by_turn_end);
    assert_eq!(
        turn_end_only.verdict,
        DeliveryAcceptanceVerdict::RejectMissingReceipt
    );

    let stale = adjudicate_engineering_delivery_acceptance(
        &DEFAULT_REVIEW_GATE_POLICY,
        ReviewGateRequest {
            turn_ended: true,
            has_review_receipt: true,
            receipt_verdict_passed: true,
            current_delivery_version: 3,
            reviewed_delivery_version: 2,
            has_open_blockers: false,
        },
    )
    .expect("stale version verdict");
    assert!(!stale.accepted);
    assert_eq!(
        stale.verdict,
        DeliveryAcceptanceVerdict::RejectStaleDeliveryVersion
    );

    let blockers = adjudicate_engineering_delivery_acceptance(
        &DEFAULT_REVIEW_GATE_POLICY,
        ReviewGateRequest {
            turn_ended: true,
            has_review_receipt: true,
            receipt_verdict_passed: true,
            current_delivery_version: 3,
            reviewed_delivery_version: 3,
            has_open_blockers: true,
        },
    )
    .expect("open blockers verdict");
    assert!(!blockers.accepted);
    assert_eq!(
        blockers.verdict,
        DeliveryAcceptanceVerdict::RejectOpenBlockers
    );

    let accepted = adjudicate_engineering_delivery_acceptance(
        &DEFAULT_REVIEW_GATE_POLICY,
        ReviewGateRequest {
            turn_ended: true,
            has_review_receipt: true,
            receipt_verdict_passed: true,
            current_delivery_version: 3,
            reviewed_delivery_version: 3,
            has_open_blockers: false,
        },
    )
    .expect("accepted verdict");
    assert!(accepted.accepted);
    assert_eq!(accepted.verdict, DeliveryAcceptanceVerdict::AcceptDelivery);
}

#[test]
fn op_and_query_adjudicate_chips_cover_all_145_ops_and_40_queries() {
    assert_eq!(RESOURCE_OP_DISPATCH_TABLE.len(), 145);
    assert_eq!(RESOURCE_QUERY_DISPATCH_TABLE.len(), 40);

    let op_chip = op_route_adjudicate_chip();
    for spec in RESOURCE_OP_DISPATCH_TABLE {
        let out = op_chip
            .run(
                &DEFAULT_DISPATCH_ADJUDICATE_POLICY,
                DispatchRouteRequest {
                    key: spec.op,
                    actor: "human",
                    project_id: "proj-a",
                    channel: "http",
                    is_external: true,
                    human_confirmed: true,
                },
            )
            .expect(spec.op);
        assert!(out.authorized);
        assert_eq!(out.key, spec.op);
        assert_eq!(out.handler_plane, spec.handler_plane);
    }

    let query_chip = query_route_adjudicate_chip();
    for spec in RESOURCE_QUERY_DISPATCH_TABLE {
        let out = query_chip
            .run(
                &DEFAULT_DISPATCH_ADJUDICATE_POLICY,
                DispatchRouteRequest {
                    key: spec.route,
                    actor: "human",
                    project_id: "proj-a",
                    channel: "http",
                    is_external: true,
                    human_confirmed: false,
                },
            )
            .expect(spec.route);
        assert!(out.authorized);
        assert_eq!(out.key, spec.route);
        assert_eq!(out.handler_plane, spec.handler_plane);
    }

    for restored_op in [
        "ticket.triage",
        "ticket.update",
        "ticket.resolve",
        "ticket.reject",
        "ticket.audit",
        "bug.dispatch_ticket",
        "project.swarm_post",
        "agent.add_board",
        "agent.add_ticket",
    ] {
        let ok = op_chip
            .run(
                &DEFAULT_DISPATCH_ADJUDICATE_POLICY,
                DispatchRouteRequest {
                    key: restored_op,
                    actor: "human",
                    project_id: "proj-a",
                    channel: "http",
                    is_external: true,
                    human_confirmed: true,
                },
            )
            .expect(restored_op);
        assert!(ok.authorized);
    }

    let human_only_denied = op_chip.run(
        &DEFAULT_DISPATCH_ADJUDICATE_POLICY,
        DispatchRouteRequest {
            key: "memory.approve",
            actor: "worker",
            project_id: "proj-a",
            channel: "tool",
            is_external: false,
            human_confirmed: false,
        },
    );
    assert_eq!(human_only_denied.unwrap_err(), "GATE_REQUIRES_HUMAN_UI");

    let confirm_denied = op_chip.run(
        &DEFAULT_DISPATCH_ADJUDICATE_POLICY,
        DispatchRouteRequest {
            key: "task.remove",
            actor: "human",
            project_id: "proj-a",
            channel: "http",
            is_external: true,
            human_confirmed: false,
        },
    );
    assert_eq!(confirm_denied.unwrap_err(), "DISPATCH_HUMAN_CONFIRM_REQUIRED");
}

#[test]
fn self_source_tech_master_chip_enforces_dual_interactive_and_plugin_write_ban() {
    let policy = SelfSourcePolicy {
        self_source_repo_path: "/Volumes/extension/code/humanagent",
        rules: SELF_SOURCE_TECH_MASTER_FLAGS,
    };
    let chip = self_source_tech_master_chip();

    let tm_ok = chip
        .run(
            &policy,
            SelfSourceRequest {
                project_repo_path: "/Volumes/extension/code/humanagent/",
                actor_role: "tech_master",
                is_plugin_write: true,
            },
        )
        .expect("tech_master allowed");
    assert!(tm_ok.allowed);
    assert!(tm_ok.is_self_source);
    assert!(tm_ok.requires_dual_interactive);
    assert_eq!(tm_ok.verdict, SelfSourceVerdict::AllowDualInteractive);

    let explicit_ok = chip
        .run(
            &policy,
            SelfSourceRequest {
                project_repo_path: "/Volumes/extension/code/humanagent",
                actor_role: "explicit",
                is_plugin_write: false,
            },
        )
        .expect("explicit interactive allowed");
    assert!(explicit_ok.allowed);

    let worker_plugin_ban = chip
        .run(
            &policy,
            SelfSourceRequest {
                project_repo_path: "/other/repo",
                actor_role: "worker",
                is_plugin_write: true,
            },
        )
        .expect("non-tech-master plugin write denied");
    assert!(!worker_plugin_ban.allowed);
    assert_eq!(
        worker_plugin_ban.verdict,
        SelfSourceVerdict::DenyNonTechMasterPluginWrite
    );

    let implicit_ban = chip
        .run(
            &policy,
            SelfSourceRequest {
                project_repo_path: "/Volumes/extension/code/humanagent",
                actor_role: "implicit",
                is_plugin_write: false,
            },
        )
        .expect("implicit banned on self source");
    assert!(!implicit_ban.allowed);
    assert_eq!(
        implicit_ban.verdict,
        SelfSourceVerdict::DenyImplicitOnSelfSource
    );
}

#[test]
fn scoped_board_route_chip_covers_all_11_kinds_16_completions_lanes_and_model_switch() {
    assert_eq!(BOARD_MESSAGE_KIND_TABLE.len(), 11);
    assert_eq!(normalize_swarm_board_scope("global").unwrap(), SwarmBoardScope::Global);
    assert_eq!(normalize_swarm_board_scope("project").unwrap(), SwarmBoardScope::Project);
    assert_eq!(normalize_swarm_board_filter("assign_done").unwrap(), SwarmBoardFilter::AssignDone);
    assert_eq!(normalize_swarm_board_filter("mentions_me").unwrap(), SwarmBoardFilter::MentionsMe);

    for &(kind, expected) in BOARD_MESSAGE_KIND_TABLE {
        let got = classify_board_message_kind(kind).expect(kind);
        assert_eq!(got, expected);
        let is_lifecycle_expected = kind == "assign" || kind == "done";
        assert_eq!(got.is_lifecycle, is_lifecycle_expected);
    }

    for row in BOARD_LANE_TABLE {
        assert_eq!(classify_board_lane(row.status, row.archived).unwrap(), row.lane);
    }
    for row in STATUS_GROUP_MATCH_TABLE {
        assert_eq!(lane_matches_status_group(row.group, row.lane).unwrap(), row.matches);
    }

    let chip = scoped_board_route_chip();
    let mut seen_count = 0usize;
    for completing_is_verifier in [false, true] {
        for has_assigned_live_verifier in [false, true] {
            for has_worker_target in [false, true] {
                for verdict_ok in [false, true] {
                    let out = chip
                        .run(
                            &DEFAULT_SCOPED_BOARD_ROUTE_POLICY,
                            ScopedBoardRouteRequest {
                                scope: "project",
                                filter: "all",
                                message_kind: "done",
                                status_group: "active",
                                task_status: TaskStatus::Waiting,
                                task_archived: false,
                                task_closed: false,
                                has_target_provider_or_model: true,
                                completing_is_verifier,
                                has_assigned_live_verifier,
                                has_worker_target,
                                verdict_ok,
                            },
                        )
                        .expect("exhaustive completion route");
                    let direct = evaluate_swarm_completion_route(
                        completing_is_verifier,
                        has_assigned_live_verifier,
                        has_worker_target,
                        verdict_ok,
                    )
                    .expect("direct route");
                    assert_eq!(out.completion_route, direct);
                    assert!(out.is_interrupt && out.is_lifecycle && out.is_assign_or_done);
                    assert_eq!(out.lane, BoardLane::Waiting);
                    assert!(out.matches_status_group);
                    assert!(out.model_switch_allowed);
                    assert_eq!(out.model_switch_action, SwarmModelSwitchAction::Allow);
                    seen_count += 1;
                }
            }
        }
    }
    assert_eq!(seen_count, 16);

    assert_eq!(
        evaluate_swarm_completion_route(false, true, true, true).unwrap(),
        SwarmCompletionRouteAction::NotifyVerifierAndParkWorker
    );
    assert_eq!(
        evaluate_swarm_completion_route(true, false, true, false).unwrap(),
        SwarmCompletionRouteAction::NotifyWorkerRework
    );
    assert_eq!(
        evaluate_swarm_completion_route(true, false, false, true).unwrap(),
        SwarmCompletionRouteAction::NotifyLeadVerified
    );

    let running_denied = chip
        .run(
            &DEFAULT_SCOPED_BOARD_ROUTE_POLICY,
            ScopedBoardRouteRequest {
                scope: "global",
                filter: "mentions_me",
                message_kind: "note",
                status_group: "completed",
                task_status: TaskStatus::Running,
                task_archived: false,
                task_closed: false,
                has_target_provider_or_model: true,
                completing_is_verifier: false,
                has_assigned_live_verifier: false,
                has_worker_target: false,
                verdict_ok: true,
            },
        )
        .expect("running model switch denied");
    assert!(!running_denied.model_switch_allowed);
    assert!(matches!(
        running_denied.model_switch_action,
        SwarmModelSwitchAction::Deny { .. }
    ));
    assert!(!running_denied.is_interrupt);
    assert!(!running_denied.matches_status_group);
    assert_eq!(running_denied.scope, SwarmBoardScope::Global);
}

#[test]
fn non_blocking_ticket_chip_covers_binding_transitions_advisory_and_issuer_return() {
    assert_eq!(TICKET_BINDING_POLICY_TABLE.len(), 16);
    for row in TICKET_BINDING_POLICY_TABLE {
        assert_eq!(
            eval_ticket_binding_policy(row.engineering_task, row.source).unwrap(),
            row.action
        );
    }
    assert_eq!(
        eval_ticket_binding_policy(true, TicketBindingSource::ValidatedOpenBugsNoActiveTicket)
            .unwrap(),
        TicketBindingAction::MintEngineeringTicket
    );
    assert_eq!(
        eval_ticket_binding_policy(false, TicketBindingSource::None).unwrap(),
        TicketBindingAction::BindExisting
    );

    let chip = non_blocking_ticket_chip();
    let resolved = chip
        .run(
            &DEFAULT_NON_BLOCKING_TICKET_POLICY,
            NonBlockingTicketRequest {
                actor: "worker",
                ticket_kind: "engineering",
                from: TicketStatus::Open,
                event: TicketEvent::Resolve,
                engineering_task: true,
                binding_source: TicketBindingSource::ValidatedOpenBugsNoActiveTicket,
                has_linked_bugs: false,
                has_review_receipt: false,
            },
        )
        .expect("non-blocking open -> resolved");
    assert_eq!(resolved.to, TicketStatus::Resolved);
    assert!(resolved.notify_issuer);
    assert_eq!(resolved.binding_action, TicketBindingAction::MintEngineeringTicket);
    assert!(resolved.advisory.is_some());

    let rejected = chip
        .run(
            &DEFAULT_NON_BLOCKING_TICKET_POLICY,
            NonBlockingTicketRequest {
                actor: "worker",
                ticket_kind: "lightweight",
                from: TicketStatus::InProgress,
                event: TicketEvent::Reject,
                engineering_task: false,
                binding_source: TicketBindingSource::ExplicitLightweight,
                has_linked_bugs: false,
                has_review_receipt: false,
            },
        )
        .expect("non-blocking reject");
    assert_eq!(rejected.to, TicketStatus::Rejected);
    assert!(rejected.notify_issuer);
    assert!(rejected.advisory.is_none());

    let reopened = chip
        .run(
            &DEFAULT_NON_BLOCKING_TICKET_POLICY,
            NonBlockingTicketRequest {
                actor: "human",
                ticket_kind: "engineering",
                from: TicketStatus::Resolved,
                event: TicketEvent::Reopen,
                engineering_task: true,
                binding_source: TicketBindingSource::ExplicitEngineering,
                has_linked_bugs: true,
                has_review_receipt: true,
            },
        )
        .expect("reopen resolved -> open");
    assert_eq!(reopened.to, TicketStatus::Open);
    assert!(!reopened.notify_issuer);
    assert!(reopened.advisory.is_none());
}
