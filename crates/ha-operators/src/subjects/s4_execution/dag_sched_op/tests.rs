use std::sync::Arc;
use super::*;


    fn make_task(id: &str, status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": id,
            "title": id,
            "directive": id,
            "ownerEpoch": 1,
            "status": status,
            "stage": stage,
            "turnCount": 1,
            "createdAt": format!("2026-12-04T00:00:{:02}Z", id.len().min(59)),
            "updatedAt": "2026-12-04T00:01:00Z",
        }))
        .expect("valid TaskSnapshot JSON");
        snap.status = status;
        snap.stage = stage;
        snap
    }

    #[test]
    fn dependency_readiness_table_covers_each_requirement_and_milestone_once() {
        let requirements = [
            ha_types::DependencyRequirement::Submitted,
            ha_types::DependencyRequirement::Accepted,
            ha_types::DependencyRequirement::Verified,
            ha_types::DependencyRequirement::LegacySuccess,
        ];
        let milestones = [
            DependencyMilestone::Pending,
            DependencyMilestone::Submitted,
            DependencyMilestone::Succeeded,
            DependencyMilestone::Accepted,
            DependencyMilestone::Verified,
            DependencyMilestone::Failed,
        ];

        assert_eq!(DEPENDENCY_EDGE_READINESS_TABLE.len(), requirements.len() * milestones.len());
        for requirement in requirements {
            for milestone in milestones {
                assert!(
                    appsdk_table_engine::find_rule(DEPENDENCY_EDGE_READINESS_TABLE, |rule| {
                        rule.state == requirement && rule.fact == milestone
                    }).expect("unique table rule")
                    .is_some(),
                    "missing dependency readiness row for {requirement:?} at {milestone:?}"
                );
            }
        }
    }

    #[test]
    fn unified_wait_graph_rejects_child_reverse_depending_on_parent_or_ancestor() {
        let mut tasks = HashMap::new();
        let root = make_task("t-root", TaskStatus::Running, Some(TaskStage::Executing));
        let mut parent = make_task("t-parent", TaskStatus::Running, Some(TaskStage::Executing));
        parent.parent_task_id = Some("t-root".into());
        let mut sibling = make_task("t-sibling", TaskStatus::Queued, Some(TaskStage::Executing));
        sibling.parent_task_id = Some("t-parent".into());
        tasks.insert(root.task_id.clone(), Arc::new(root.clone()));
        tasks.insert(parent.task_id.clone(), Arc::new(parent.clone()));
        tasks.insert(sibling.task_id.clone(), Arc::new(sibling.clone()));

        // Direct child -> parent cycle rejected
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-parent".into()],
            &tasks,
        )
        .is_err());

        // 2-hop child -> root ancestor cycle rejected
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-root".into()],
            &tasks,
        )
        .is_err());

        // Valid sibling dependency allowed
        assert!(validate_task_wait_graph_admission(
            "t-child",
            Some("t-parent"),
            &["t-sibling".into()],
            &tasks,
        )
        .is_ok());
    }

    #[test]
    fn diagnose_manager_scope_covers_all_four_steps() {
        let mut tasks = HashMap::new();
        // 1. Terminal parent + orphaned ReadyForReview child
        let parent_done = make_task("t-parent-done", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let mut orphan_child = make_task("t-orphan-rfr", TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        orphan_child.parent_task_id = Some("t-parent-done".into());
        // 2. Top-level unreviewed ReadyForReview task
        let top_rfr = make_task("t-top-rfr", TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        // 3. Stale running task missing from live active/queue pool (bottleneck for t-down)
        let mut stale_run = make_task("t-stale-run", TaskStatus::Running, Some(TaskStage::Executing));
        stale_run.write_scope = vec!["src/a.rs".into()];
        let mut downstream = make_task("t-downstream", TaskStatus::Queued, Some(TaskStage::Executing));
        downstream.depends_on = vec!["t-stale-run".into()];
        // 4. Two stopped tasks: one conflicts with t-stale-run on src/a.rs, one is disjoint on src/b.rs
        let mut stopped_conflict = make_task("t-stop-conflict", TaskStatus::Stopped, Some(TaskStage::Executing));
        stopped_conflict.write_scope = vec!["src/a.rs".into()];
        let mut stopped_disjoint = make_task("t-stop-disjoint", TaskStatus::Stopped, Some(TaskStage::Executing));
        stopped_disjoint.write_scope = vec!["src/b.rs".into()];

        for t in [parent_done, orphan_child, top_rfr, stale_run, downstream, stopped_conflict, stopped_disjoint] {
            tasks.insert(t.task_id.clone(), Arc::new(t.clone()));
        }

        let diag = diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 3);
        // Step 1: state counts
        assert_eq!(diag.state_counts.total, 7);
        assert_eq!(diag.state_counts.ready_for_review, 2);
        assert_eq!(diag.state_counts.stopped, 2);
        // Step 2: anomalies include orphan_ready_for_review, unreviewed_top_level_ready_for_review, stale_running_not_in_pool, stopped_unclosed_task
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-orphan-rfr" && a.kind == "orphan_ready_for_review"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-top-rfr" && a.kind == "unreviewed_top_level_ready_for_review"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-stale-run" && a.kind == "stale_running_not_in_pool"));
        assert!(diag.anomalies.iter().any(|a| a.task_id == "t-stop-disjoint" && a.kind == "stopped_unclosed_task"));
        // Step 3: t-stale-run is ranked #1 because it has downstream bottleneck_score = 1
        assert_eq!(diag.prioritized_runnable[0].task_id, "t-stale-run");
        assert_eq!(diag.prioritized_runnable[0].bottleneck_score, 1);
        // Step 4: path suggestions do not filter otherwise runnable tasks from the batch.
        assert!(diag.concurrent_batch_ids.contains(&"t-stale-run".to_string()));
        assert!(diag.concurrent_batch_ids.contains(&"t-stop-disjoint".to_string()));
        assert!(diag.concurrent_batch_ids.contains(&"t-stop-conflict".to_string()));
    }

    #[test]
    fn submitted_dependency_waits_for_formal_acceptance() {
        let mut upstream = make_task(
            "t-submitted",
            TaskStatus::ReadyForReview,
            Some(TaskStage::ReadyForReview),
        );
        let mut downstream = make_task(
            "t-dependent",
            TaskStatus::Queued,
            Some(TaskStage::Executing),
        );
        downstream.depends_on = vec![upstream.task_id.clone()];
        let mut tasks = HashMap::new();
        tasks.insert(upstream.task_id.clone(), Arc::new(upstream.clone()));
        tasks.insert(downstream.task_id.clone(), Arc::new(downstream.clone()));
        let submitted = summarize_dag_state(&tasks, &HashSet::new());
        assert!(!submitted.ready_ids.contains(&downstream.task_id));
        assert!(!submitted.blocked_by_failure.iter().any(|b| b.task_id == downstream.task_id));

        let diagnosis_while_submitted =
            diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 2);
        assert!(!diagnosis_while_submitted
            .prioritized_runnable
            .iter()
            .any(|task| task.task_id == downstream.task_id));
        assert!(!diagnosis_while_submitted
            .concurrent_batch_ids
            .contains(&downstream.task_id));

        upstream.status = TaskStatus::Succeeded;
        upstream.stage = Some(TaskStage::Closed);
        tasks.insert(upstream.task_id.clone(), Arc::new(upstream.clone()));
        let accepted = summarize_dag_state(&tasks, &HashSet::new());
        assert!(accepted.ready_ids.contains(&downstream.task_id));
        let diagnosis_after_acceptance =
            diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 2);
        assert!(diagnosis_after_acceptance
            .prioritized_runnable
            .iter()
            .any(|task| task.task_id == downstream.task_id));
    }

    #[test]
    fn per_edge_submitted_accepted_and_verified_rules_are_distinct() {
        let mut prerequisite = make_task(
            "t-prerequisite",
            TaskStatus::ReadyForReview,
            Some(TaskStage::ReadyForReview),
        );
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Submitted), DependencyReadiness::Satisfied);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Accepted), DependencyReadiness::Waiting);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting);
        let mut downstream = make_task("t-downstream-edge", TaskStatus::Queued, Some(TaskStage::Executing));
        downstream.depends_on = vec![prerequisite.task_id.clone()];
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Accepted);
        let mut tasks = HashMap::from([
            (prerequisite.task_id.clone(), Arc::new(prerequisite.clone())),
            (downstream.task_id.clone(), Arc::new(downstream.clone())),
        ]);
        assert!(!summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Submitted);
        tasks.insert(downstream.task_id.clone(), Arc::new(downstream.clone()));
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));

        prerequisite.status = TaskStatus::Succeeded;
        prerequisite.stage = Some(TaskStage::Closed);
        prerequisite.accepted_delivery_event_id = Some("checkpoint-1".into());
        prerequisite.accepted_delivery_version = Some(3);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::ExecutedPendingReview);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Accepted), DependencyReadiness::Satisfied);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting);
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Accepted);
        tasks.insert(prerequisite.task_id.clone(), Arc::new(prerequisite.clone()));
        tasks.insert(downstream.task_id.clone(), Arc::new(downstream.clone()));
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
        downstream.dependency_requirements.insert(prerequisite.task_id.clone(), ha_types::DependencyRequirement::Verified);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::ExecutedPendingReview);
        tasks.insert(prerequisite.task_id.clone(), Arc::new(prerequisite.clone()));
        tasks.insert(downstream.task_id.clone(), Arc::new(downstream.clone()));
        assert!(!summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));

        prerequisite.stage = Some(TaskStage::Executing);
        prerequisite.delivery_outcome = Some(ha_types::DeliveryOutcome::VerifiedDelivered);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Waiting,
            "a submitted verified-delivery label is not formal closure evidence");
        prerequisite.stage = Some(TaskStage::Closed);
        assert_eq!(dependency_edge_readiness(&prerequisite, ha_types::DependencyRequirement::Verified), DependencyReadiness::Satisfied);
        tasks.insert(prerequisite.task_id.clone(), Arc::new(prerequisite.clone()));
        tasks.insert(downstream.task_id.clone(), Arc::new(downstream.clone()));
        assert!(summarize_dag_state(&tasks, &HashSet::new()).ready_ids.contains(&downstream.task_id));
    }

    #[test]
    fn wait_edge_and_producer_tables_cover_every_combination_uniquely() {
        for exists in [false, true] {
            for archived in [false, true] {
                for failed in [false, true] {
                    for active in [false, true] {
                        for unclosed in [false, true] {
                            for live_producer in [false, true] {
                                let row = appsdk_table_engine::find_rule(
                                    UPSTREAM_PRODUCER_AVAILABILITY_TABLE,
                                    |r| {
                                        r.upstream_exists == exists
                                            && opt_eq(r.upstream_archived, archived)
                                            && opt_eq(r.upstream_failed_or_stopped, failed)
                                            && opt_eq(r.upstream_active_or_submitted, active)
                                            && opt_eq(r.upstream_succeeded_unclosed, unclosed)
                                            && opt_eq(r.has_live_settlement_producer, live_producer)
                                    },
                                )
                                .expect("UPSTREAM_PRODUCER_AVAILABILITY_TABLE must be unambiguous");
                                assert!(
                                    row.is_some(),
                                    "missing producer row for ({exists},{archived},{failed},{active},{unclosed},{live_producer})"
                                );
                            }
                        }
                    }
                }
            }
        }

        for req in [
            ha_types::DependencyRequirement::Submitted,
            ha_types::DependencyRequirement::Accepted,
            ha_types::DependencyRequirement::Verified,
            ha_types::DependencyRequirement::LegacySuccess,
        ] {
            for readiness in [
                DependencyReadiness::Waiting,
                DependencyReadiness::Satisfied,
                DependencyReadiness::Failed,
            ] {
                for avail in [
                    UpstreamProducerAvailability::ActiveOrPendingExecution,
                    UpstreamProducerAvailability::ExpectedFutureProducer,
                    UpstreamProducerAvailability::NoFutureProducer,
                ] {
                    let row = appsdk_table_engine::find_rule(DEPENDENCY_WAIT_EDGE_TABLE, |r| {
                        opt_eq(r.requirement, req)
                            && r.base_readiness == readiness
                            && opt_eq(r.producer_availability, avail)
                    })
                    .expect("DEPENDENCY_WAIT_EDGE_TABLE must be unambiguous");
                    assert!(
                        row.is_some(),
                        "missing wait-edge row for ({req:?}, {readiness:?}, {avail:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn succeeded_awaiting_verified_retains_wait_graph_edge_and_catches_cycle() {
        let mut upstream = make_task(
            "t-accepted-unverified",
            TaskStatus::Succeeded,
            Some(TaskStage::Executing),
        );
        upstream.accepted_delivery_event_id = Some("ev-1".into());
        upstream.accepted_delivery_version = Some(1);
        upstream.delivery_outcome = Some(ha_types::DeliveryOutcome::ExecutedPendingReview);
        upstream.manager_id = Some("proj:implicit".into());

        let mut reviewer = make_task(
            "t-reviewer",
            TaskStatus::Running,
            Some(TaskStage::Executing),
        );
        reviewer.parent_task_id = Some(upstream.task_id.clone());
        reviewer.subagent_role = Some(ha_types::SubagentRole::Reviewer);

        let mut downstream = make_task(
            "t-wait-verified",
            TaskStatus::Queued,
            Some(TaskStage::Executing),
        );
        downstream.depends_on = vec![upstream.task_id.clone()];
        downstream.dependency_requirements.insert(
            upstream.task_id.clone(),
            ha_types::DependencyRequirement::Verified,
        );

        let tasks = HashMap::from([
            (upstream.task_id.clone(), Arc::new(upstream.clone())),
            (reviewer.task_id.clone(), Arc::new(reviewer.clone())),
            (downstream.task_id.clone(), Arc::new(downstream.clone())),
        ]);

        let plan = evaluate_dependency_wait_edge_in_scope(
            Some(&upstream),
            ha_types::DependencyRequirement::Verified,
            &tasks,
        )
        .unwrap();
        assert_eq!(plan.readiness, DependencyReadiness::Waiting);
        assert_eq!(plan.wait_reason, DependencyWaitReason::AwaitingVerifiedClosure);
        assert_eq!(
            plan.producer_availability,
            UpstreamProducerAvailability::ExpectedFutureProducer
        );
        assert!(
            plan.retain_wait_graph_edge,
            "Succeeded without Verified MUST retain its Wait-For Graph edge"
        );

        let active_edges = collect_active_wait_graph_edges(&tasks).unwrap();
        assert!(
            active_edges.iter().any(|e| {
                e.waiter == downstream.task_id
                    && e.target == upstream.task_id
                    && e.kind
                        == WaitGraphEdgeKind::ExplicitDependency(
                            DependencyWaitReason::AwaitingVerifiedClosure
                        )
            }),
            "wait graph must retain downstream -> Succeeded(unverified) edge: {active_edges:?}"
        );

        // Creating a child of the active Reviewer that depends on `t-wait-verified` closes the cycle:
        // t-rev-child -> t-wait-verified -> t-accepted-unverified -> t-reviewer -> t-rev-child
        let cycle = validate_task_wait_graph_admission(
            "t-rev-child",
            Some(&reviewer.task_id),
            &[downstream.task_id.clone()],
            &tasks,
        );
        assert!(
            cycle.is_err(),
            "cycle through Succeeded-awaiting-Verified upstream MUST be rejected"
        );
    }

    #[test]
    fn dead_producer_terminal_upstream_fails_explicitly_with_recovery_owner() {
        let mut upstream = make_task(
            "t-closed-unverified",
            TaskStatus::Succeeded,
            Some(TaskStage::Closed),
        );
        upstream.delivery_outcome = Some(ha_types::DeliveryOutcome::InvestigatedOnly);
        upstream.manager_id = Some("proj:implicit".into());

        let mut downstream = make_task(
            "t-blocked-by-dead-producer",
            TaskStatus::Queued,
            Some(TaskStage::Executing),
        );
        downstream.depends_on = vec![upstream.task_id.clone()];
        downstream.dependency_requirements.insert(
            upstream.task_id.clone(),
            ha_types::DependencyRequirement::Verified,
        );
        downstream.manager_id = Some("proj:explicit".into());

        let tasks = HashMap::from([
            (upstream.task_id.clone(), Arc::new(upstream.clone())),
            (downstream.task_id.clone(), Arc::new(downstream.clone())),
        ]);

        let plan = evaluate_dependency_wait_edge_in_scope(
            Some(&upstream),
            ha_types::DependencyRequirement::Verified,
            &tasks,
        )
        .unwrap();
        assert_eq!(plan.readiness, DependencyReadiness::Failed);
        assert_eq!(
            plan.wait_reason,
            DependencyWaitReason::UpstreamTerminalWithoutProducer
        );
        assert_eq!(
            plan.producer_availability,
            UpstreamProducerAvailability::NoFutureProducer
        );
        assert!(!plan.retain_wait_graph_edge);
        assert!(plan.requires_explicit_failure_recovery);

        let (owner_kind, owner_key) =
            resolve_dependency_recovery_owner(Some(&upstream), &downstream).unwrap();
        assert_eq!(owner_kind, DependencyRecoveryOwnerKind::UpstreamManager);
        assert_eq!(owner_key, "proj:implicit");

        let summary = summarize_dag_state(&tasks, &HashSet::new());
        assert!(!summary.ready_ids.contains(&downstream.task_id));
        assert!(summary
            .blocked_by_failure
            .iter()
            .any(|b| b.task_id == downstream.task_id && b.failed_deps == vec![upstream.task_id.clone()]));

        let diag = diagnose_manager_scope(&tasks, &HashSet::new(), &HashSet::new(), 2);
        assert!(diag.anomalies.iter().any(|a| {
            a.task_id == downstream.task_id
                && a.kind == "blocked_by_unrecoverable_upstream"
                && a.reason.contains("proj:implicit")
        }));
    }

    #[test]
    fn wait_edge_table_rejects_ambiguous_rule_conflict_explicitly() {
        let upstream = make_task(
            "t-running",
            TaskStatus::Running,
            Some(TaskStage::Executing),
        );
        let tasks = HashMap::from([(upstream.task_id.clone(), Arc::new(upstream.clone()))]);
        let mut conflicting_edges = DEPENDENCY_WAIT_EDGE_TABLE.to_vec();
        conflicting_edges.push(DependencyWaitEdgeRule {
            requirement: Some(ha_types::DependencyRequirement::Verified),
            base_readiness: DependencyReadiness::Waiting,
            producer_availability: Some(UpstreamProducerAvailability::ActiveOrPendingExecution),
            readiness: DependencyReadiness::Failed,
            wait_reason: DependencyWaitReason::UpstreamTerminalWithoutProducer,
            retain_wait_graph_edge: false,
            requires_explicit_failure_recovery: true,
        });
        let err = evaluate_dependency_wait_edge_with_tables(
            Some(&upstream),
            ha_types::DependencyRequirement::Verified,
            &tasks,
            UPSTREAM_PRODUCER_AVAILABILITY_TABLE,
            &conflicting_edges,
        )
        .unwrap_err();
        assert!(
            err.contains("TABLE_RULE_AMBIGUOUS"),
            "conflicting wait-edge table must return explicit ambiguity error: {err}"
        );
    }

    #[test]
    fn validate_dependency_edges_for_dispatch_allows_waiting_and_rejects_dead_upstream() {
        let failed = make_task("t-dead", TaskStatus::Failed, Some(TaskStage::Closed));
        let running = make_task("t-running", TaskStatus::Running, Some(TaskStage::Executing));
        let done = make_task("t-done", TaskStatus::Succeeded, Some(TaskStage::Closed));
        let tasks = HashMap::from([
            (failed.task_id.clone(), Arc::new(failed)),
            (running.task_id.clone(), Arc::new(running)),
            (done.task_id.clone(), Arc::new(done)),
        ]);
        let reqs = std::collections::BTreeMap::new();
        assert!(validate_dependency_edges_for_dispatch(&["t-done".into()], &reqs, &tasks).is_ok());
        assert!(validate_dependency_edges_for_dispatch(&["t-running".into()], &reqs, &tasks).is_ok());
        let dead_err = validate_dependency_edges_for_dispatch(&["t-dead".into()], &reqs, &tasks)
            .expect_err("dead upstream must be rejected pre-write");
        assert!(dead_err.contains("死上游依赖拒绝"));
    }

    #[test]
    fn bug_2026_1220_midflight_rewire_and_stop_tables_are_total_and_unique() {
        for is_archived in [false, true] {
            for is_closed in [false, true] {
                for is_terminal in [false, true] {
                    for is_manager in [false, true] {
                        for is_running in [false, true] {
                            for mutates_depends_on in [false, true] {
                                for mutates_directive_or_title in [false, true] {
                                    let act = evaluate_swarm_rewire_admission(
                                        SwarmRewireAdmissionFacts {
                                            is_archived,
                                            is_closed,
                                            is_terminal,
                                            is_manager,
                                            is_running,
                                            mutates_depends_on,
                                            mutates_directive_or_title,
                                        },
                                    )
                                    .expect("SWARM_REWIRE_ADMISSION_TABLE must be total and unique");
                                    if is_archived || is_closed || is_terminal {
                                        assert_eq!(act, SwarmRewireAdmissionAction::RejectTerminal);
                                    } else if !is_manager {
                                        assert_eq!(
                                            act,
                                            SwarmRewireAdmissionAction::RejectUnauthorized
                                        );
                                    } else if is_running && mutates_depends_on {
                                        assert_eq!(
                                            act,
                                            SwarmRewireAdmissionAction::RejectRunningDepMutation
                                        );
                                    } else if !mutates_depends_on && !mutates_directive_or_title {
                                        assert_eq!(
                                            act,
                                            SwarmRewireAdmissionAction::RejectEmptyMutation
                                        );
                                    } else {
                                        assert_eq!(act, SwarmRewireAdmissionAction::Allow);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        for is_self_task in [false, true] {
            for is_manager in [false, true] {
                for is_archived_or_closed_or_terminal in [false, true] {
                    let act = evaluate_swarm_stop_admission(SwarmStopAdmissionFacts {
                        is_self_task,
                        is_manager,
                        is_archived_or_closed_or_terminal,
                    })
                    .expect("SWARM_STOP_ADMISSION_TABLE must be total and unique");
                    if is_self_task {
                        assert_eq!(act, SwarmStopAdmissionAction::RejectSelfStop);
                    } else if !is_manager {
                        assert_eq!(act, SwarmStopAdmissionAction::RejectUnauthorized);
                    } else if is_archived_or_closed_or_terminal {
                        assert_eq!(act, SwarmStopAdmissionAction::IdempotentTerminal);
                    } else {
                        assert_eq!(act, SwarmStopAdmissionAction::Allow);
                    }
                }
            }
        }

        let up_a = make_task("t-a", TaskStatus::Running, Some(TaskStage::Executing));
        let mut q_b = make_task("t-b", TaskStatus::Queued, Some(TaskStage::Dispatching));
        q_b.depends_on = vec!["t-a".into()];
        let mut q_c = make_task("t-c", TaskStatus::Queued, Some(TaskStage::Dispatching));
        q_c.depends_on = vec!["t-b".into()];
        let dead = make_task("t-dead", TaskStatus::Failed, Some(TaskStage::Closed));
        let tasks = HashMap::from([
            ("t-a".into(), Arc::new(up_a)),
            ("t-b".into(), Arc::new(q_b)),
            ("t-c".into(), Arc::new(q_c)),
            ("t-dead".into(), Arc::new(dead)),
        ]);
        let reqs = std::collections::BTreeMap::new();
        let req_upd = std::collections::BTreeMap::from([(
            "t-a".into(),
            ha_types::DependencyRequirement::Submitted,
        )]);
        let (next_deps, next_reqs) = plan_swarm_rewire_depends_on(
            &["t-a".into()],
            &reqs,
            None,
            &["t-a".into()],
            &[],
            Some(&req_upd),
            "t-b",
            &tasks,
        )
        .unwrap();
        assert_eq!(next_deps, vec!["t-a".to_string()]);
        assert_eq!(
            next_reqs.get("t-a").copied(),
            Some(ha_types::DependencyRequirement::Submitted)
        );
        assert!(plan_swarm_rewire_depends_on(
            &["t-a".into()],
            &reqs,
            None,
            &["t-c".into()],
            &[],
            None,
            "t-b",
            &tasks,
        )
        .is_err());
        assert!(plan_swarm_rewire_depends_on(
            &["t-a".into()],
            &reqs,
            None,
            &["t-dead".into()],
            &[],
            None,
            "t-b",
            &tasks,
        )
        .unwrap_err()
        .contains("死上游依赖拒绝"));
    }

    #[test]
    fn parent_close_dispatch_and_dead_node_tables_are_total_and_unique() {
        for r in [
            DependencyReadiness::Satisfied,
            DependencyReadiness::Waiting,
            DependencyReadiness::Failed,
        ] {
            let _ = evaluate_dispatch_dependency_admission(r)
                .expect("DISPATCH_DEPENDENCY_ADMISSION_TABLE must be total and unique");
        }

        for archived in [false, true] {
            for is_closed in [false, true] {
                for is_active in [false, true] {
                    for has_live_descendants in [false, true] {
                        for parent_outcome_is_succeeded in [false, true] {
                            for status in [
                                TaskStatus::Created,
                                TaskStatus::Queued,
                                TaskStatus::Running,
                                TaskStatus::Waiting,
                                TaskStatus::Blocked,
                                TaskStatus::ReadyForReview,
                                TaskStatus::Succeeded,
                                TaskStatus::Stopped,
                                TaskStatus::Failed,
                            ] {
                                let act = evaluate_parent_close_child_settlement(
                                    ParentCloseChildSettlementFacts {
                                        archived,
                                        is_closed,
                                        is_active,
                                        has_live_descendants,
                                        parent_outcome_is_succeeded,
                                        status,
                                    },
                                )
                                .expect("PARENT_CLOSE_CHILD_SETTLEMENT_TABLE must be total and unique");
                                if archived || is_closed || is_active || has_live_descendants {
                                    assert_eq!(act, ParentCloseChildSettlementAction::Skip);
                                } else if status == TaskStatus::Succeeded
                                    && !parent_outcome_is_succeeded
                                {
                                    assert_eq!(
                                        act,
                                        ParentCloseChildSettlementAction::CloseWithParentOutcome
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        for parent_dead in [false, true] {
            for has_live_desc in [false, true] {
                let act = evaluate_parent_death_descendant_cascade(ParentDeathCascadeFacts {
                    parent_is_terminal_dead: parent_dead,
                    has_live_descendants: has_live_desc,
                })
                .expect("PARENT_DEATH_DESCENDANT_CASCADE_TABLE must be total and unique");
                let expected = if parent_dead && has_live_desc {
                    ParentDeathCascadeAction::CascadeStopLiveDescendants
                } else {
                    ParentDeathCascadeAction::None
                };
                assert_eq!(act, expected);
            }
        }

        for is_dead_node in [false, true] {
            for has_live_parent in [false, true] {
                for dispatcher_already_notified in [false, true] {
                    let act = evaluate_dead_node_disposition(DeadNodeDispositionFacts {
                        is_dead_node,
                        has_live_parent,
                        dispatcher_already_notified,
                    })
                    .expect("DEAD_NODE_DISPOSITION_TABLE must be total and unique");
                    if !is_dead_node {
                        assert_eq!(act, DeadNodeDispositionAction::Ignore);
                    } else if !has_live_parent {
                        assert_eq!(act, DeadNodeDispositionAction::ForceKillOrphanDeadNode);
                    } else if dispatcher_already_notified {
                        assert_eq!(act, DeadNodeDispositionAction::Ignore);
                    } else {
                        assert_eq!(act, DeadNodeDispositionAction::NotifyDispatcherForRebuild);
                    }
                }
            }
        }

        for mask in 0usize..512 {
            let facts = OrphanTerminalCleanupFacts {
                is_unclosed_failed_or_stopped: mask & 1 != 0,
                is_unclosed_ready_for_review_child: mask & 2 != 0,
                has_parent_id: mask & 4 != 0,
                has_live_parent: mask & 8 != 0,
                has_live_downstream_dependent: mask & 16 != 0,
                has_live_children: mask & 32 != 0,
                is_stale_past_grace: mask & 64 != 0,
                has_pending_human_gate: mask & 128 != 0,
                is_shared_main_session: mask & 256 != 0,
            };
            let act = evaluate_orphan_terminal_cleanup(facts)
                .expect("ORPHAN_TERMINAL_CLEANUP_TABLE must cover all 512 combinations cleanly");
            let guarded = facts.has_pending_human_gate
                || facts.is_shared_main_session
                || facts.has_live_children
                || facts.has_live_downstream_dependent
                || facts.has_live_parent;
            let expected = if guarded {
                OrphanTerminalCleanupAction::Keep
            } else if facts.has_parent_id
                && (facts.is_unclosed_failed_or_stopped
                    || (facts.is_unclosed_ready_for_review_child && facts.is_stale_past_grace))
            {
                OrphanTerminalCleanupAction::AutoCloseOrphan
            } else if !facts.has_parent_id
                && facts.is_unclosed_failed_or_stopped
                && facts.is_stale_past_grace
            {
                OrphanTerminalCleanupAction::AutoCloseOrphan
            } else {
                OrphanTerminalCleanupAction::Keep
            };
            assert_eq!(act, expected, "mismatch for {:?}", facts);
        }
    }
