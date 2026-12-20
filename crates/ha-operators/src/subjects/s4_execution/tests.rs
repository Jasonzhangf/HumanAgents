use super::*;

    use ha_types::SubagentRole;
    use serde_json::json;

    fn snap(task_id: &str, status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
        let mut s: TaskSnapshot = serde_json::from_value(json!({
            "taskId": task_id,
            "title": format!("Title {task_id}"),
            "directive": "do work",
            "projectId": "p1",
            "status": status,
            "ownerEpoch": 0,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z"
        }))
        .unwrap();
        s.stage = stage;
        s
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s4_chips() {
        let create_insp = s4_task_create_admission().inspect();
        assert_eq!(
            create_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "ValidateInboundTrust",
                "NormalizeTaskIdentityAndLineage",
                "AdjudicateWaitGraphAdmission",
            ]
        );
        pipeline_runtime::graph_topology(&create_insp.graph).unwrap();
        assert_eq!(create_insp.graph.id, "S4TaskCreateAdmission");

        let wakeup_insp = s4_task_wakeup().inspect();
        assert_eq!(
            wakeup_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["L0IdempotencyGate", "PlanTaskWakeupRoute"]
        );
        pipeline_runtime::graph_topology(&wakeup_insp.graph).unwrap();
        assert_eq!(wakeup_insp.graph.id, "S4TaskWakeup");

        let mutate_insp = s4_task_mutation().inspect();
        assert_eq!(
            mutate_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["ValidateTaskMutationTarget", "PlanRunningDeliveryOrPatch"]
        );
        pipeline_runtime::graph_topology(&mutate_insp.graph).unwrap();
        assert_eq!(mutate_insp.graph.id, "S4TaskMutation");

        let audit_insp = s4_dead_upstream_audit_dispatch().inspect();
        assert_eq!(
            audit_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["ResolveDeadUpstreamAuditScope", "PlanDeadUpstreamAuditDispatch"]
        );
        pipeline_runtime::graph_topology(&audit_insp.graph).unwrap();
        assert_eq!(audit_insp.graph.id, "S4DeadUpstreamAuditDispatch");

        let handoff_insp = s4_dead_upstream_cleanup_handoff().inspect();
        assert_eq!(
            handoff_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["EvaluateDeadUpstreamCleanupGate", "BuildDeadUpstreamCleanupTask"]
        );
        pipeline_runtime::graph_topology(&handoff_insp.graph).unwrap();
        assert_eq!(handoff_insp.graph.id, "S4DeadUpstreamCleanupHandoff");
    }

    #[test]
    fn create_admission_chip_enforces_external_trust_normalization_and_wait_graph() {
        let tasks = HashMap::new();
        let err = s4_task_create_admission()
            .run(
                &tasks,
                TaskCreateAdmissionRequest {
                    input: Box::new(TaskCreateInput {
                        title: "External".into(),
                        directive: "bypass".into(),
                        project_id: Some("p1".into()),
                        agent_key: Some("p1:implicit".into()),
                        ..Default::default()
                    }),
                    trust: TaskCreateTrust::External,
                    auto_dispatch: false,
                    pending_cross_ticket: false,
                    fallback_task_id: "task-ext-1".into(),
                    reviewer_parent_snapshot: None,
                    bound_ticket: None,
                },
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(err, KernelError::InboundRoleForbidden { .. }));

        // Bare `:implicit` expands using projectId, and Reviewer captures parent's delivery version.
        let mut parent = snap("parent-1", TaskStatus::Running, Some(TaskStage::Executing));
        parent.task_kind = Some(TaskKind::Coding);
        parent.delivery_version = 7;
        let mut tasks_with_parent = HashMap::new();
        tasks_with_parent.insert(parent.task_id.clone(), parent.clone());

        let admitted = s4_task_create_admission()
            .run(
                &tasks_with_parent,
                TaskCreateAdmissionRequest {
                    input: Box::new(TaskCreateInput {
                        title: "Review".into(),
                        directive: "review code".into(),
                        project_id: Some("p1".into()),
                        parent_task_id: Some("parent-1".into()),
                        agent_key: Some(":implicit".into()),
                        initial_owner: Some(":implicit".into()),
                        subagent_role: Some(SubagentRole::Reviewer),
                        task_kind: Some(TaskKind::Search),
                        ..Default::default()
                    }),
                    trust: TaskCreateTrust::Internal,
                    auto_dispatch: false,
                    pending_cross_ticket: false,
                    fallback_task_id: "task-rev-1".into(),
                    reviewer_parent_snapshot: Some(Box::new(parent)),
                    bound_ticket: None,
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(admitted.task.task_id(), "task-rev-1");
        assert_eq!(admitted.agent_key.as_deref(), Some("p1:implicit"));
        assert_eq!(admitted.initial_owner.as_deref(), Some("p1:implicit"));
        assert_eq!(admitted.reviewed_delivery_version, Some(7));
        assert_eq!(admitted.route, TaskCreateRoute::CreateNew);

        // Self-dependency wait-graph cycle is rejected cleanly.
        let cycle_err = s4_task_create_admission()
            .run(
                &tasks_with_parent,
                TaskCreateAdmissionRequest {
                    input: Box::new(TaskCreateInput {
                        task_id: Some("task-cycle".into()),
                        title: "Cycle".into(),
                        directive: "loop".into(),
                        depends_on: vec!["task-cycle".into()],
                        ..Default::default()
                    }),
                    trust: TaskCreateTrust::Internal,
                    auto_dispatch: false,
                    pending_cross_ticket: false,
                    fallback_task_id: "task-cycle".into(),
                    reviewer_parent_snapshot: None,
                    bound_ticket: None,
                },
            )
            .unwrap()
            .unwrap_err();
        assert!(cycle_err.to_string().contains("等待图"), "{cycle_err}");
    }

    #[test]
    fn wakeup_chip_covers_all_four_routes() {
        let s_dup = snap("t-1", TaskStatus::Succeeded, None);
        let duplicate = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_dup),
                    is_active: false,
                    already_persisted_in_input: true,
                    delivery_event_id: Some("ev-1"),
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: None,
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(duplicate.route, TaskWakeupRoute::SkipDuplicate);

        let s_closed = snap("t-1", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let closed = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_closed),
                    is_active: false,
                    already_persisted_in_input: false,
                    delivery_event_id: None,
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: None,
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(closed.route, TaskWakeupRoute::SkipDuplicate);

        let s_reopen = snap("t-1", TaskStatus::Succeeded, Some(TaskStage::Executing));
        let reopen = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_reopen),
                    is_active: false,
                    already_persisted_in_input: false,
                    delivery_event_id: None,
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: Some("note"),
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(reopen.route, TaskWakeupRoute::ReopenAndEnqueue);

        let s_defer = snap("t-1", TaskStatus::Running, Some(TaskStage::Executing));
        let defer = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_defer),
                    is_active: true,
                    already_persisted_in_input: false,
                    delivery_event_id: None,
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: None,
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(defer.route, TaskWakeupRoute::DeferWhileActive);

        let s_direct = snap("t-1", TaskStatus::Waiting, Some(TaskStage::Executing));
        let direct = s4_task_wakeup()
            .run(
                &TaskWakeupContext {
                    snapshot: Some(&s_direct),
                    is_active: false,
                    already_persisted_in_input: false,
                    delivery_event_id: None,
                },
                TaskWakeupRequest {
                    task_id: "t-1",
                    reopen_reason: "wakeup",
                    progress_note: None,
                    source: "comm_send",
                },
            )
            .unwrap();
        assert_eq!(direct.route, TaskWakeupRoute::EnqueueDirectly);
    }

    #[test]
    fn mutation_chip_plans_steer_queue_and_rejects_terminal_revival() {
        let running = snap("t-run", TaskStatus::Running, Some(TaskStage::Executing));
        let steer = s4_task_mutation()
            .run(
                &TaskMutationContext {
                    target_snapshot: Some(&running),
                    target_task_id: "t-run",
                    caller_task_id: "t-caller",
                    caller_agent_key: "p1:explicit",
                    origin_anchor: Some("[原始需求锚点 · Origin Anchor]"),
                    existing_queued_followup_id: None,
                    delivery_mode: None,
                },
                TaskMutationRequest {
                    title: None,
                    progress_note: None,
                    directive: Some("pivot now"),
                    stage: None,
                },
            )
            .unwrap();
        assert_eq!(steer.mode, TaskMutationMode::SteerActive);
        assert!(steer.aligned_directive.unwrap().contains("原始需求锚点"));

        let queued = s4_task_mutation()
            .run(
                &TaskMutationContext {
                    target_snapshot: Some(&running),
                    target_task_id: "t-run",
                    caller_task_id: "t-caller",
                    caller_agent_key: "p1:explicit",
                    origin_anchor: None,
                    existing_queued_followup_id: Some("t-dup"),
                    delivery_mode: Some("queue"),
                },
                TaskMutationRequest {
                    title: None,
                    progress_note: None,
                    directive: Some("next task"),
                    stage: None,
                },
            )
            .unwrap();
        assert_eq!(queued.mode, TaskMutationMode::QueueFollowup);
        assert_eq!(queued.dedupe_followup_task_id.as_deref(), Some("t-dup"));
        assert_eq!(queued.followup_title.as_deref(), Some("后续排队：next task"));

        let closed = snap("t-closed", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let revive_err = s4_task_mutation()
            .run(
                &TaskMutationContext {
                    target_snapshot: Some(&closed),
                    target_task_id: "t-closed",
                    caller_task_id: "t-closed",
                    caller_agent_key: "p1:implicit",
                    origin_anchor: None,
                    existing_queued_followup_id: None,
                    delivery_mode: None,
                },
                TaskMutationRequest {
                    title: None,
                    progress_note: None,
                    directive: None,
                    stage: Some("executing"),
                },
            )
            .unwrap_err();
        assert!(revive_err.contains("已关闭任务不可再置为 stage=executing"), "{revive_err}");
    }

    #[test]
    fn close_turn_chip_wiring_and_conservation_decisions() {
        let insp = s4_task_close_turn().inspect();
        assert_eq!(insp.graph.id, "S4TaskCloseTurn");
        assert_eq!(
            insp.execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "ValidateCloseTurnOwnership",
                "AdjudicateCloseTurnConservation",
                "PlanCloseTurnSideEffects",
            ]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();

        let base_close_ctx = |target: TaskSnapshot| CloseTurnContext {
            target_task: Some(target),
            is_shared_main_session: true,
            target_belongs_to_holder_project: true,
            ..Default::default()
        };
        let base_close_body = |task_id: &'static str| ha_types::CloseTurnRequestBody {
            mode: CloseTurnMode::TaskClose,
            target_task_id: task_id,
            caller_task_id: task_id,
            holder: "p1:explicit",
            outcome: "succeeded",
            raw_summary: Some("Done cleanly"),
            user_reply: Some("### 结论摘要\nDone cleanly"),
            raw_stop_reason: Some("completed"),
            raw_next_step: Some("无需后续动作"),
            raw_delivery_outcome: None,
            checkpoint_title: None,
            should_rollback: false,
            explicit_verdict: None,
            raw_report_path: None,
            wait_since_board_seq: None,
            raw_wake_on_board: None,
        };

        // 1. Unauthorized actor yields exact KernelError::TaskCloseForbidden
        let mut foreign_task = snap("t-close-1", TaskStatus::Running, Some(TaskStage::Executing));
        foreign_task.creator_id = Some("p2:explicit".into());
        foreign_task.agent_key = Some("p2:implicit".into());
        let forbidden = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    target_belongs_to_holder_project: false,
                    ..base_close_ctx(foreign_task)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    holder: "p1:implicit",
                    ..base_close_body("t-close-1")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(forbidden, KernelError::TaskCloseForbidden { .. }));

        // 2. Explicit user-facing close without userReply is rejected (no silent fallback)
        let mut own_top = snap("t-top", TaskStatus::Running, Some(TaskStage::Executing));
        own_top.creator_id = Some("user".into());
        own_top.agent_key = Some("p1:explicit".into());
        let missing_reply_err = s4_task_close_turn()
            .run(
                &base_close_ctx(own_top.clone()),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    user_reply: None,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            missing_reply_err.to_string().contains("HA-ERR-INPUT-001"),
            "top-level task.close without userReply must fail with HA-ERR-INPUT-001: {missing_reply_err}"
        );

        // 2a. Missing stopReason, missing nextStep, and mismatched (outcome, stopReason) are rejected
        let missing_stop_reason = s4_task_close_turn()
            .run(
                &base_close_ctx(own_top.clone()),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    raw_stop_reason: None,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            missing_stop_reason.to_string().contains("HA-ERR-INPUT-001"),
            "{missing_stop_reason}"
        );
        let missing_next_step = s4_task_close_turn()
            .run(
                &base_close_ctx(own_top.clone()),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    raw_next_step: None,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            missing_next_step.to_string().contains("HA-ERR-INPUT-001"),
            "{missing_next_step}"
        );
        let mismatch_err = s4_task_close_turn()
            .run(
                &base_close_ctx(own_top.clone()),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    raw_stop_reason: Some("blocked"),
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            mismatch_err.to_string().contains("HA-ERR-INPUT-002"),
            "{mismatch_err}"
        );

        // Valid blocked close emits ui_conclusion_outcome == "blocked"
        let blocked_close = s4_task_close_turn()
            .run(
                &base_close_ctx(own_top.clone()),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    outcome: "stopped",
                    raw_stop_reason: Some("blocked"),
                    raw_next_step: Some("等待用户确认方案"),
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(blocked_close.ui_conclusion_outcome, "blocked");
        assert_eq!(blocked_close.stop_reason, Some(ha_types::CloseStopReason::Blocked));

        // 2b. Passing userReply on a delegated child / non-user-facing task is rejected cleanly
        let mut child_task = snap("t-child", TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        child_task.creator_id = Some("p1:explicit".into());
        child_task.agent_key = Some("p1:implicit".into());
        let child_with_reply_err = s4_task_close_turn()
            .run(
                &base_close_ctx(child_task.clone()),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    caller_task_id: "t-top",
                    ..base_close_body("t-child")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            child_with_reply_err.to_string().contains("HA-ERR-INPUT-002"),
            "child task.close with userReply must fail explicitly: {child_with_reply_err}"
        );
        let child_without_reply = s4_task_close_turn()
            .run(
                &base_close_ctx(child_task),
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    caller_task_id: "t-top",
                    user_reply: None,
                    raw_stop_reason: None,
                    raw_next_step: None,
                    ..base_close_body("t-child")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(child_without_reply.effect, ha_types::CloseTurnEffectKind::Close);

        // 3. Live children block task.close(succeeded)
        let live_child_err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    live_child_ids: vec!["child-1".into()],
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(base_close_body("t-top")),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            live_child_err.to_string().contains("HA-ERR-FSM-001"),
            "{live_child_err}"
        );

        // 4. Unsettled inbound ticket blocks shared main session close
        let ticket_err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    unsettled_inbound_ticket_id: Some("tkt-9".into()),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(base_close_body("t-top")),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            ticket_err.to_string().contains("HA-ERR-GATE-004"),
            "{ticket_err}"
        );

        // 5. Engineering delivery acceptance via adjudicate_engineering_delivery_acceptance
        own_top.task_kind = Some(TaskKind::Coding);
        own_top.delivery_version = 2;
        let receipt = ha_types::ReviewReceipt {
            receipt_id: "rcpt-ok".into(),
            review_ticket_id: None,
            reviewer_task_id: "rev-1".into(),
            reviewed_task_id: Some("t-top".into()),
            reviewed_delivery_version: Some(2),
            reviewer_agent_key: "p1:implicit".into(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "ok".into(),
            summary: "verified".into(),
            report_path: Some("/tmp/review.md".into()),
            issued_at: "2026-12-15T00:00:00Z".into(),
        };
        let admitted_close = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    delivery_facts: Some(ha_types::CloseTurnDeliveryFacts {
                        requires_engineering_review: true,
                        review_tier: ha_types::ReviewTier::L1ConsolidatedRoot,
                        ticket_kind: None,
                        has_code_or_file_changes: true,
                        has_live_children_or_delegations: false,
                        latest_receipt: Some(receipt),
                        latest_receipt_report_fact: ha_types::CloseTurnReportFileFact::Valid {
                            path: "/tmp/review.md".into(),
                            bytes: 512,
                        },
                        delegated_children: ha_types::CloseTurnDelegatedChildrenFact::NotApplicable,
                    }),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    raw_delivery_outcome: Some("verified_delivered"),
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(admitted_close.effect, ha_types::CloseTurnEffectKind::Close);
        assert_eq!(
            admitted_close.verified_review_receipt_id.as_deref(),
            Some("rcpt-ok")
        );

        // 6. TurnEnd: CasConflict preserved, shared session yields Idle, Worker -> Reviewer handoff
        let mut stale_expected = own_top.clone();
        stale_expected.owner_epoch = 99;
        let cas_err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(stale_expected),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(matches!(cas_err, KernelError::CasConflict { .. }));

        // Top-level user task with no inflight delegations and NO userSummary is rejected
        let silent_idle_err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(own_top.clone()),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    user_reply: None,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap_err();
        assert!(
            silent_idle_err.to_string().contains("HA-ERR-INPUT-001"),
            "silent Idle turn.end without userSummary must fail: {silent_idle_err}"
        );

        // Top-level user task with no inflight delegations yields cleanly to Idle standby with explicit userSummary
        let standby_turn = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(own_top.clone()),
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(standby_turn.effect, ha_types::CloseTurnEffectKind::Idle);

        // Top-level user task with inflight delegations enters Wait even without userSummary
        let wait_turn = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(own_top.clone()),
                    has_inflight_delegations: true,
                    ..base_close_ctx(own_top.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    user_reply: None,
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(wait_turn.effect, ha_types::CloseTurnEffectKind::Wait);
        assert!(wait_turn.check_board_lost_wakeup);

        // Shared main session with non-user agent creator yields Idle
        let mut shared_idle_snap = own_top;
        shared_idle_snap.creator_id = Some("p2:explicit".into());
        let idle_turn = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    expected_turn_snapshot: Some(shared_idle_snap.clone()),
                    ..base_close_ctx(shared_idle_snap)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    raw_wake_on_board: Some("mentions_only"),
                    wait_since_board_seq: Some(12),
                    ..base_close_body("t-top")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(idle_turn.effect, ha_types::CloseTurnEffectKind::Idle);
        assert!(idle_turn.retain_from_queue);
        assert!(idle_turn.check_board_lost_wakeup);
        assert_eq!(idle_turn.wake_on_board.as_deref(), Some("mentions"));
        assert!(idle_turn.emit_user_chat);

        let mut worker = snap("wrk-1", TaskStatus::Running, Some(TaskStage::Executing));
        worker.parent_task_id = Some("lead-1".into());
        worker.creator_id = Some("p1:implicit".into());
        worker.agent_key = Some("p1:implicit".into());
        worker.subagent_role = Some(SubagentRole::Worker);
        let worker_return = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    is_shared_main_session: false,
                    ..base_close_ctx(worker)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    raw_delivery_outcome: Some("executed_pending_review"),
                    ..base_close_body("wrk-1")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(worker_return.effect, ha_types::CloseTurnEffectKind::Return);
        assert_eq!(
            worker_return.hybrid_handoff,
            ha_types::CloseTurnHybridHandoffAction::WakeLeader {
                target_task_id: Some("lead-1".into()),
                rejection_breaker_tripped: false,
            }
        );

        // 7. TurnEnd: 2 rejections do NOT trip the 10-round breaker; MAX_REVIEW_REJECT_ROUNDS (10)
        //    escalates outcome to failed
        let mk_rej = |idx: usize| ha_types::ReviewReceipt {
            receipt_id: format!("r{idx}"),
            review_ticket_id: None,
            reviewer_task_id: format!("rev-{idx}"),
            reviewed_task_id: Some("imp-1".into()),
            reviewed_delivery_version: Some(1),
            reviewer_agent_key: "p1:implicit".into(),
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "rejected".into(),
            summary: format!("bad {idx}"),
            report_path: Some(format!("/tmp/r{idx}.md")),
            issued_at: "2026-12-15T00:00:00Z".into(),
        };
        let mut two_rej_task = snap("imp-1", TaskStatus::Running, Some(TaskStage::Executing));
        two_rej_task.creator_id = Some("p1:explicit".into());
        two_rej_task.agent_key = Some("p1:implicit".into());
        two_rej_task.task_kind = Some(TaskKind::Coding);
        two_rej_task.delivery_version = 1;
        two_rej_task.review_receipts = vec![mk_rej(1), mk_rej(2)];
        let under_limit = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    is_shared_main_session: false,
                    requires_engineering_review: true,
                    has_valid_review_escalation_recipient: true,
                    ..base_close_ctx(two_rej_task.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    ..base_close_body("imp-1")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(under_limit.outcome, "succeeded");
        assert!(!under_limit.review_breaker_escalated);

        let mut breaker_task = two_rej_task;
        for idx in 3..=ha_types::MAX_REVIEW_REJECT_ROUNDS {
            breaker_task.review_receipts.push(mk_rej(idx));
        }
        let breaker_escalated = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    is_shared_main_session: false,
                    requires_engineering_review: true,
                    has_valid_review_escalation_recipient: true,
                    ..base_close_ctx(breaker_task)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    ..base_close_body("imp-1")
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!(breaker_escalated.outcome, "failed");
        assert!(breaker_escalated.review_breaker_escalated);
        assert!(breaker_escalated.summary.contains("熔断"));

        // 8. Reviewer TurnEnd allows sleep (`Wait`) when inflight managed exec/delegation exists,
        //    and still enforces mandatory `verdict` + `reportPath` when no inflight work remains.
        let mut rev = snap("rev-managed-1", TaskStatus::Running, Some(TaskStage::Executing));
        rev.project_id = Some("p1".into());
        rev.parent_task_id = Some("parent-1".into());
        rev.creator_id = Some("p1:implicit".into());
        rev.agent_key = Some("p1:implicit".into());
        rev.current_owner = Some("p1:implicit".into());
        rev.subagent_role = Some(SubagentRole::Reviewer);

        let sleep_admitted = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    has_inflight_delegations: true,
                    is_shared_main_session: false,
                    ..base_close_ctx(rev.clone())
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    raw_summary: Some("已发起托管测试，休眠等待结果投递"),
                    ..base_close_body("rev-managed-1")
                }),
            )
            .expect("chip ok")
            .expect("reviewer sleeping on inflight managed command must succeed");
        assert_eq!(sleep_admitted.effect, ha_types::CloseTurnEffectKind::Wait);
        assert_eq!(sleep_admitted.turn_end_task_status, Some(TaskStatus::Waiting));

        let err = s4_task_close_turn()
            .run(
                &CloseTurnContext {
                    has_inflight_delegations: false,
                    is_shared_main_session: false,
                    ..base_close_ctx(rev)
                },
                CloseTurnRequest::new(ha_types::CloseTurnRequestBody {
                    mode: CloseTurnMode::TurnEnd,
                    holder: "p1:implicit",
                    raw_summary: Some("结束"),
                    ..base_close_body("rev-managed-1")
                }),
            )
            .expect("chip ok")
            .expect_err("reviewer finishing without inflight work must provide verdict");
        assert!(err.to_string().contains("verdict"));
    }

    #[test]
    fn s4_dead_upstream_audit_dispatch_and_cleanup_handoff_chips_work_without_directive_markers() {
        let mut up = snap("task-up-1", TaskStatus::Stopped, Some(TaskStage::Closed));
        up.project_id = Some("p1".into());
        up.agent_key = Some("p1:implicit".into());
        let mut down = snap("task-down-1", TaskStatus::Waiting, Some(TaskStage::Executing));
        down.project_id = Some("p1".into());
        down.agent_key = Some("p1:implicit".into());
        down.depends_on = vec!["task-up-1".into()];

        let mut tasks = HashMap::from([
            (up.task_id.clone(), up),
            (down.task_id.clone(), down),
        ]);

        let active_ids = HashSet::new();
        let dispatch_ctx = DeadUpstreamAuditDispatchContext {
            tasks: &tasks,
            active_ids: &active_ids,
            audit_prompt_template: ha_config::DEAD_UPSTREAM_AUDIT_PROMPT_TEMPLATE,
        };
        assert!(std::mem::size_of::<ResolvedDeadUpstreamAuditScope>() <= 128);
        assert!(std::mem::size_of::<EvaluatedDeadUpstreamCleanupGate>() <= 128);

        // 1. Fresh dispatch spawns a typed DeadUpstreamAudit targeting p1:auditor
        let plan = s4_dead_upstream_audit_dispatch()
            .run(
                &dispatch_ctx,
                DeadUpstreamAuditDispatchRequest {
                    project_id: "p1".into(),
                    requested_task_ids: Vec::new(),
                    focus: Some("重点排查重复节点".into()),
                },
            )
            .expect("chip run ok");
        let (spawn_dir, spawn_dp) = match plan {
            AdmittedDeadUpstreamAuditDispatch::SpawnAudit(plan) => {
                assert_eq!(plan.auditor_key, "p1:auditor");
                assert_eq!(plan.audited_task_ids, vec!["task-down-1".to_string()]);
                assert_eq!(plan.dead_upstream_ids, vec!["task-up-1".to_string()]);
                assert_eq!(plan.dispatch_purpose.kind, DispatchPurposeKind::DeadUpstreamAudit);
                assert_eq!(plan.dispatch_purpose.target_id.as_deref(), Some("p1"));
                assert_eq!(plan.dispatch_purpose.scope_ids, vec!["task-down-1".to_string()]);
                assert!(plan.directive.contains("重点排查重复节点"));
                assert!(!plan.directive.contains("dead-upstream-audit:"));
                (plan.directive, plan.dispatch_purpose)
            }
            other => panic!("expected SpawnAudit, got {other:?}"),
        };

        // 2. Inserting live audit triggers typed ReuseExisting on second call
        let mut audit = snap("audit-chip-1", TaskStatus::Queued, Some(TaskStage::Dispatching));
        audit.project_id = Some("p1".into());
        audit.agent_key = Some("p1:auditor".into());
        audit.subagent_role = Some(SubagentRole::Auditor);
        audit.task_category = TaskCategory::DeepAudit;
        audit.directive = spawn_dir;
        audit.dispatch_purpose = Some(spawn_dp);
        tasks.insert(audit.task_id.clone(), audit.clone());

        let dispatch_ctx2 = DeadUpstreamAuditDispatchContext {
            tasks: &tasks,
            active_ids: &active_ids,
            audit_prompt_template: ha_config::DEAD_UPSTREAM_AUDIT_PROMPT_TEMPLATE,
        };
        let reused = s4_dead_upstream_audit_dispatch()
            .run(
                &dispatch_ctx2,
                DeadUpstreamAuditDispatchRequest {
                    project_id: "p1".into(),
                    requested_task_ids: Vec::new(),
                    focus: None,
                },
            )
            .expect("chip run ok");
        match reused {
            AdmittedDeadUpstreamAuditDispatch::ReuseExisting(plan) => {
                assert_eq!(plan.existing_task_id, "audit-chip-1");
                assert_eq!(plan.projection.phase, "audit_queued");
                assert_eq!(plan.projection.step1_cls, "is-active");
            }
            other => panic!("expected ReuseExisting, got {other:?}"),
        }

        // 3. Stage-2 cleanup handoff skips queued/failed audits, dispatches once on Succeeded
        let handoff_ctx1 = DeadUpstreamCleanupHandoffContext {
            tasks: &tasks,
            cleanup_prompt_template: ha_config::DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE,
        };
        let skip_queued = s4_dead_upstream_cleanup_handoff()
            .run(
                &handoff_ctx1,
                DeadUpstreamCleanupHandoffRequest {
                    audit_task_id: "audit-chip-1".into(),
                },
            )
            .expect("handoff chip ok");
        assert!(matches!(skip_queued, AdmittedDeadUpstreamCleanupHandoff::Skip { .. }));

        audit.status = TaskStatus::Succeeded;
        audit.stage = Some(TaskStage::Closed);
        audit.output = "| task-up-1 | 可关闭清理 | 已失效 |".into();
        tasks.insert("audit-chip-1".into(), audit);

        let handoff_ctx2 = DeadUpstreamCleanupHandoffContext {
            tasks: &tasks,
            cleanup_prompt_template: ha_config::DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE,
        };
        let handoff = s4_dead_upstream_cleanup_handoff()
            .run(
                &handoff_ctx2,
                DeadUpstreamCleanupHandoffRequest {
                    audit_task_id: "audit-chip-1".into(),
                },
            )
            .expect("handoff chip ok");
        let cleanup_dp = match handoff {
            AdmittedDeadUpstreamCleanupHandoff::DispatchCleanup(plan) => {
                assert_eq!(plan.target_agent_key, "p1:explicit");
                assert_eq!(plan.delivery_event_id, "dead-upstream-cleanup:audit-chip-1");
                assert_eq!(plan.dispatch_purpose.kind, DispatchPurposeKind::DeadUpstreamCleanup);
                assert_eq!(plan.dispatch_purpose.source_task_id.as_deref(), Some("audit-chip-1"));
                assert!(plan.directive.contains("可关闭清理"));
                plan.dispatch_purpose
            }
            other => panic!("expected DispatchCleanup, got {other:?}"),
        };

        // 4. Existing Stage-2 cleanup task triggers idempotent Skip via DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE
        let mut cleanup = snap("task-cln-1", TaskStatus::Queued, Some(TaskStage::Dispatching));
        cleanup.project_id = Some("p1".into());
        cleanup.agent_key = Some("p1:explicit".into());
        cleanup.dispatch_purpose = Some(cleanup_dp);
        tasks.insert(cleanup.task_id.clone(), cleanup);

        let handoff_ctx3 = DeadUpstreamCleanupHandoffContext {
            tasks: &tasks,
            cleanup_prompt_template: ha_config::DEAD_UPSTREAM_CLEANUP_PROMPT_TEMPLATE,
        };
        let skip_dup = s4_dead_upstream_cleanup_handoff()
            .run(
                &handoff_ctx3,
                DeadUpstreamCleanupHandoffRequest {
                    audit_task_id: "audit-chip-1".into(),
                },
            )
            .expect("handoff chip ok");
        assert!(matches!(
            skip_dup,
            AdmittedDeadUpstreamCleanupHandoff::Skip { reason: "already_handed_off" }
        ));
    }
