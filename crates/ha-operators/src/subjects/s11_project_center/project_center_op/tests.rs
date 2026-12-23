use std::sync::Arc;
    use super::*;

    const ALL_TASK_STATUSES: [TaskStatus; 9] = [
        TaskStatus::Created,
        TaskStatus::Queued,
        TaskStatus::Running,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
        TaskStatus::Stopped,
        TaskStatus::Succeeded,
        TaskStatus::Failed,
        TaskStatus::ReadyForReview,
    ];

    #[test]
    fn board_column_table_is_exhaustive_unique_and_responsive_to_rule_mutation() {
        for is_closed in [false, true] {
            for status in ALL_TASK_STATUSES {
                for awaits_review in [false, true] {
                    let col = evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
                        is_closed,
                        status,
                        awaits_review,
                    })
                    .expect("every combination must match uniquely");
                    if is_closed {
                        assert_eq!(col, ProjectCenterBoardColumn::Done);
                    }
                }
            }
        }
        assert_eq!(
            evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
                is_closed: false,
                status: TaskStatus::Waiting,
                awaits_review: true,
            })
            .unwrap(),
            ProjectCenterBoardColumn::PendingReview
        );
        assert_eq!(
            evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
                is_closed: false,
                status: TaskStatus::Waiting,
                awaits_review: false,
            })
            .unwrap(),
            ProjectCenterBoardColumn::Pending
        );

        // Rule-mutation proof: mutating the Running row changes the decision immediately.
        let mut mutated = PROJECT_CENTER_BOARD_COLUMN_TABLE.to_vec();
        for row in &mut mutated {
            if !row.is_closed && row.status == Some(TaskStatus::Running) {
                row.column = ProjectCenterBoardColumn::PendingReview;
            }
        }
        assert_eq!(
            evaluate_project_center_board_column_with_table(
                ProjectCenterBoardColumnFacts {
                    is_closed: false,
                    status: TaskStatus::Running,
                    awaits_review: false,
                },
                &mutated
            )
            .unwrap(),
            ProjectCenterBoardColumn::PendingReview
        );
    }

    #[test]
    fn member_dual_status_tables_are_exhaustive_and_distinguish_healthy_wait_from_running() {
        for has_task in [false, true] {
            for is_closed in [false, true] {
                for status in ALL_TASK_STATUSES {
                    for has_unsatisfied_dependency in [false, true] {
                        for awaits_review in [false, true] {
                            for has_error in [false, true] {
                                let _ = evaluate_member_business_status(MemberBusinessStatusFacts {
                                    has_task,
                                    is_closed,
                                    status,
                                    has_unsatisfied_dependency,
                                    awaits_review,
                                    has_error,
                                })
                                .expect("business status table must be exhaustive and conflict-free");
                            }
                        }
                    }
                }
            }
        }
        for agent_offline in [false, true] {
            for in_active_pool in [false, true] {
                for has_ever_run in [false, true] {
                    let _ = evaluate_member_runtime_status(MemberRuntimeStatusFacts {
                        agent_offline,
                        in_active_pool,
                        has_ever_run,
                    })
                    .expect("runtime status table must be exhaustive and conflict-free");
                }
            }
        }

        // Submitted worker with released runtime is healthy (`submitted` + `released`)
        assert_eq!(
            evaluate_member_business_status(MemberBusinessStatusFacts {
                has_task: true,
                is_closed: false,
                status: TaskStatus::ReadyForReview,
                has_unsatisfied_dependency: false,
                awaits_review: false,
                has_error: false,
            })
            .unwrap(),
            MemberBusinessStatus::Submitted
        );
        assert_eq!(
            evaluate_member_runtime_status(MemberRuntimeStatusFacts {
                agent_offline: false,
                in_active_pool: false,
                has_ever_run: true,
            })
            .unwrap(),
            MemberRuntimeStatus::Released
        );

        // Dependency-waiting worker that hasn't started yet (`waiting_dependency` + `not_started`)
        assert_eq!(
            evaluate_member_business_status(MemberBusinessStatusFacts {
                has_task: true,
                is_closed: false,
                status: TaskStatus::Queued,
                has_unsatisfied_dependency: true,
                awaits_review: false,
                has_error: false,
            })
            .unwrap(),
            MemberBusinessStatus::WaitingDependency
        );
        assert_eq!(
            evaluate_member_runtime_status(MemberRuntimeStatusFacts {
                agent_offline: false,
                in_active_pool: false,
                has_ever_run: false,
            })
            .unwrap(),
            MemberRuntimeStatus::NotStarted
        );
    }

    #[test]
    fn goal_stage_and_needs_attention_tables_are_exhaustive_and_passive() {
        for na in [false, true] {
            for ip in [false, true] {
                for pr in [false, true] {
                    for wt in [false, true] {
                        for dn in [false, true] {
                            let label = evaluate_project_goal_stage(ProjectGoalStageFacts {
                                has_needs_attention: na,
                                has_in_progress: ip,
                                has_pending_review: pr,
                                has_waiting: wt,
                                has_done: dn,
                            })
                            .expect("goal stage table must cover every combination uniquely");
                            assert!(!label.is_empty());
                        }
                    }
                }
            }
        }

        for eligible in [false, true] {
            for internal in [false, true] {
                for human_ap in [false, true] {
                    for feedback in [false, true] {
                        let kind = evaluate_task_needs_attention(TaskNeedsAttentionFacts {
                            is_eligible_wait_state: eligible,
                            is_internal_non_human_role: internal,
                            has_explicit_human_approval: human_ap,
                            is_feedback_ask_user: feedback,
                        })
                        .expect("needs attention table must cover every combination uniquely");
                        if !eligible || internal || !human_ap {
                            assert_eq!(kind, TaskNeedsAttentionKind::None);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hybrid_board_handoff_table_is_exhaustive_unique_and_enforces_single_track_leader_routing() {
        let roles = [
            HybridHandoffActorRole::Worker,
            HybridHandoffActorRole::Reviewer,
            HybridHandoffActorRole::Other,
        ];
        let verdicts = [
            HybridReviewVerdict::None,
            HybridReviewVerdict::Ok,
            HybridReviewVerdict::Rejected,
        ];

        for actor_role in roles {
            for outcome_succeeded in [false, true] {
                for delivery_outcome_pending_review in [false, true] {
                    for review_verdict in verdicts {
                        for rejection_breaker_tripped in [false, true] {
                            let act = evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                                actor_role,
                                outcome_succeeded,
                                delivery_outcome_pending_review,
                                review_verdict,
                                rejection_breaker_tripped,
                            })
                            .expect("hybrid handoff table must be exhaustive and conflict-free");
                            match actor_role {
                                HybridHandoffActorRole::Other => {
                                    assert_eq!(act, HybridBoardHandoffAction::NotApplicable);
                                }
                                HybridHandoffActorRole::Worker
                                | HybridHandoffActorRole::Reviewer => {
                                    assert_eq!(act, HybridBoardHandoffAction::WakeLeader);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Table-mutation proof: mutating the Worker row changes outcome immediately
        let mut mutated = HYBRID_BOARD_HANDOFF_TABLE.to_vec();
        for row in &mut mutated {
            if row.actor_role == HybridHandoffActorRole::Worker {
                row.action = HybridBoardHandoffAction::NotApplicable;
            }
        }
        assert_eq!(
            evaluate_hybrid_board_handoff_with_table(
                HybridBoardHandoffFacts {
                    actor_role: HybridHandoffActorRole::Worker,
                    outcome_succeeded: true,
                    delivery_outcome_pending_review: true,
                    review_verdict: HybridReviewVerdict::None,
                    rejection_breaker_tripped: false,
                },
                &mutated
            )
            .unwrap(),
            HybridBoardHandoffAction::NotApplicable
        );

        // Conflict-rejection proof: duplicate matching rule in table MUST be rejected by find_rule
        let mut conflicting = HYBRID_BOARD_HANDOFF_TABLE.to_vec();
        conflicting.push(HybridBoardHandoffRule {
            actor_role: HybridHandoffActorRole::Worker,
            outcome_succeeded: Some(true),
            delivery_outcome_pending_review: Some(true),
            review_verdict: None,
            rejection_breaker_tripped: None,
            action: HybridBoardHandoffAction::NotApplicable,
        });
        let conflict_err = evaluate_hybrid_board_handoff_with_table(
            HybridBoardHandoffFacts {
                actor_role: HybridHandoffActorRole::Worker,
                outcome_succeeded: true,
                delivery_outcome_pending_review: true,
                review_verdict: HybridReviewVerdict::None,
                rejection_breaker_tripped: false,
            },
            &conflicting,
        )
        .expect_err("conflicting table rules must be rejected by appsdk_table_engine::find_rule");
        assert!(
            conflict_err.contains("conflict"),
            "expected conflict error, got: {conflict_err}"
        );
    }

    #[test]
    fn ui_schema_exports_all_nine_project_center_tabs_and_dual_member_statuses() {
        let schema = export_project_center_ui_schema_json();
        let tabs = schema["projectCenterTabs"].as_array().unwrap();
        assert_eq!(tabs.len(), 9);
        assert_eq!(tabs[0]["id"], "overview");
        assert_eq!(tabs[0]["default"], true);
        assert_eq!(tabs[0]["mobilePrimary"], true);
        assert_eq!(tabs[4]["id"], "design");
        assert_eq!(tabs[4]["mobilePrimary"], false);
        assert_eq!(schema["memberBusinessStatuses"]["waiting_dependency"]["healthy"], true);
        assert_eq!(schema["memberBusinessStatuses"]["waiting_dependency"]["badgeCls"], "pc-biz-waiting");
        assert_eq!(schema["memberBusinessStatuses"]["executing"]["badgeCls"], "pc-biz-executing");
        assert_eq!(schema["memberBusinessStatuses"]["pending_review"]["badgeCls"], "pc-biz-review");
        assert_eq!(schema["memberRuntimeStatuses"]["released"]["healthy"], true);
        assert_eq!(schema["memberRuntimeStatuses"]["released"]["badgeCls"], "pc-rt-released");
        assert_eq!(schema["memberRuntimeStatuses"]["not_started"]["badgeCls"], "pc-rt-not-started");
        assert_eq!(schema["memberRuntimeStatuses"]["offline"]["healthy"], false);
        assert_eq!(schema["memberRuntimeStatuses"]["offline"]["badgeCls"], "pc-rt-offline");
    }

    #[test]
    fn swarm_model_switch_and_board_wake_tables_are_total_and_mutually_exclusive() {
        let all_statuses = [
            TaskStatus::Created,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::Waiting,
            TaskStatus::Blocked,
            TaskStatus::ReadyForReview,
            TaskStatus::Succeeded,
            TaskStatus::Failed,
            TaskStatus::Stopped,
        ];
        for status in all_statuses {
            for is_closed in [false, true] {
                for has_target in [false, true] {
                    let res = evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                        status,
                        is_closed,
                        has_target_provider_or_model: has_target,
                    });
                    assert!(
                        res.is_ok(),
                        "model switch table must cover ({status:?}, closed={is_closed}, target={has_target}): {res:?}"
                    );
                }
            }
        }
        assert!(matches!(
            evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                status: TaskStatus::Waiting,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Allow
        ));
        assert!(matches!(
            evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                status: TaskStatus::ReadyForReview,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Allow
        ));
        assert!(matches!(
            evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                status: TaskStatus::Succeeded,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Allow
        ));
        assert!(matches!(
            evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                status: TaskStatus::Running,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Deny { .. }
        ));

        for (kind, exp_handler, exp_read_only, exp_label) in [
            (UrgentItemKind::AskUser, UrgentHandlerKind::Human, false, "需要你回复"),
            (UrgentItemKind::Approval, UrgentHandlerKind::Human, false, "待人工审批"),
            (UrgentItemKind::DesignPausedForHuman, UrgentHandlerKind::Human, false, "设计方案待裁决"),
            (UrgentItemKind::DeadUpstream, UrgentHandlerKind::Agent, true, "依赖阻塞"),
            (UrgentItemKind::PendingReview, UrgentHandlerKind::Agent, true, "内部待审"),
            (UrgentItemKind::Failed, UrgentHandlerKind::Agent, true, "异常未闭环"),
        ] {
            let row = evaluate_urgent_action_guidance(kind).expect("urgent guidance must cover kind");
            assert_eq!(row.handler_kind, exp_handler);
            assert_eq!(row.read_only, exp_read_only);
            assert_eq!(row.status_label, exp_label);
            assert!(!row.expected_input.trim().is_empty());
        }

        assert!(is_board_interrupt_kind("question"));
        assert!(is_board_interrupt_kind("blocker"));
        assert!(is_board_interrupt_kind("status"));
        assert!(!is_board_interrupt_kind("note"));
        assert!(!is_board_interrupt_kind("progress"));
        assert!(!is_board_interrupt_kind("brief"));
        assert!(!is_board_interrupt_kind("handoff"));
        assert!(!is_board_interrupt_kind("review_ok"));

        for is_interrupt in [false, true] {
            for self_author in [false, true] {
                for is_closed in [false, true] {
                    for running in [false, true] {
                        for mentioned in [false, true] {
                            for broadcast_all in [false, true] {
                                for wake_any in [false, true] {
                                    let res = evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                                        is_interrupt_kind: is_interrupt,
                                        is_self_author: self_author,
                                        is_closed,
                                        is_actively_running: running,
                                        is_explicitly_mentioned: mentioned,
                                        is_broadcast_all: broadcast_all,
                                        wake_on_any: wake_any,
                                    });
                                    assert!(res.is_ok(), "board wake table must be total: {res:?}");
                                    if !is_interrupt {
                                        assert_eq!(res.unwrap(), SwarmBoardWakeAction::Ignore);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(
            evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_interrupt_kind: true,
                is_self_author: false,
                is_closed: false,
                is_actively_running: false,
                is_explicitly_mentioned: true,
                is_broadcast_all: false,
                wake_on_any: false,
            })
            .unwrap(),
            SwarmBoardWakeAction::DeliverMentionWake
        );
        assert_eq!(
            evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_interrupt_kind: true,
                is_self_author: false,
                is_closed: false,
                is_actively_running: true,
                is_explicitly_mentioned: true,
                is_broadcast_all: false,
                wake_on_any: false,
            })
            .unwrap(),
            SwarmBoardWakeAction::DeferRequeueIfRunning
        );
        assert_eq!(
            evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_interrupt_kind: false,
                is_self_author: false,
                is_closed: false,
                is_actively_running: false,
                is_explicitly_mentioned: true,
                is_broadcast_all: true,
                wake_on_any: true,
            })
            .unwrap(),
            SwarmBoardWakeAction::Ignore
        );
    }

    #[test]
    fn semantic_graph_tables_are_exhaustive_exclusive_and_compute_critical_path() {
        for has_dead in [false, true] {
            for has_wait in [false, true] {
                for has_rev in [false, true] {
                    for has_active in [false, true] {
                        for all_ok in [false, true] {
                            let d = evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
                                has_dead_nodes: has_dead,
                                has_waiting_nodes: has_wait,
                                has_review_nodes: has_rev,
                                has_active_nodes: has_active,
                                all_succeeded: all_ok,
                            })
                            .expect("tree global status table must cover all facts");
                            if has_dead {
                                assert_eq!(d.status, GraphTreeGlobalStatus::CriticalBlocked);
                            }
                        }
                    }
                }
            }
        }

        for has_up in [false, true] {
            for has_dead in [false, true] {
                for all_sat in [false, true] {
                    evaluate_graph_local_dep_status(GraphLocalDepStatusFacts {
                        has_upstream: has_up,
                        has_dead_upstream: has_dead,
                        all_satisfied: all_sat,
                    })
                    .expect("local dep status table must be exhaustive");
                }
            }
        }

        for has_links in [false, true] {
            for on_cp in [false, true] {
                for has_dead in [false, true] {
                    for has_wait in [false, true] {
                        for has_dep in [false, true] {
                            evaluate_graph_socket_state(GraphSocketStateFacts {
                                has_links,
                                on_critical_path: on_cp,
                                has_dead_link: has_dead,
                                has_waiting_link: has_wait,
                                has_dependency_link: has_dep,
                            })
                            .expect("socket state table must be exhaustive");
                        }
                    }
                }
            }
        }

        for is_dep in [false, true] {
            for on_cp in [false, true] {
                for dead in [false, true] {
                    for sat in [false, true] {
                        evaluate_graph_edge_visual_kind(GraphEdgeVisualFacts {
                            is_dependency: is_dep,
                            on_critical_path: on_cp,
                            dead_producer: dead,
                            satisfied: sat,
                        })
                        .expect("edge visual kind table must be exhaustive");
                    }
                }
            }
        }

        for role in [
            "explicit",
            "ceo",
            "implicit",
            "worker",
            "reviewer",
            "auditor",
            "patrol",
            "memory",
            "unknown_role",
        ] {
            assert!(!resolve_graph_semantic_role(role).unwrap().is_empty());
        }

        for dead in [false, true] {
            for bs in [
                MemberBusinessStatus::Executing,
                MemberBusinessStatus::WaitingDependency,
                MemberBusinessStatus::Submitted,
                MemberBusinessStatus::PendingReview,
                MemberBusinessStatus::Completed,
                MemberBusinessStatus::Idle,
                MemberBusinessStatus::Failed,
            ] {
                assert!(evaluate_graph_critical_node_weight(dead, bs).is_ok());
            }
        }

        let bug_ids = ["BUG-proj-787818a8-0018".to_string()];
        let sem_out = {
            use pipeline_runtime::ontology::CompositeChip;
            crate::subjects::s11_graph_semantic_plan::s11_graph_semantic_abstraction_plan()
                .run(
                    &crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionContext {
                        raw_title: "Ticket [tkt-proj-787818a8-0206] [BUG-proj-787818a8-0018] [P0][State-CAS] 修复状态跃迁静默吞错",
                        bug_ids: &bug_ids,
                        waiting_reason: None,
                        checkpoint_summary: None,
                        directive: "",
                        policy: &crate::subjects::s11_graph_semantic_plan::DEFAULT_GRAPH_SEMANTIC_POLICY_TABLE,
                    },
                    crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionRequest { delivery_outcome: None },
                )
                .unwrap()
        };
        let (title, badges) = (sem_out.semantic_title, sem_out.record_badges);
        assert_eq!(title, "修复状态跃迁静默吞错");
        assert_eq!(badges, vec!["BUG-0018", "TKT-0206", "P0"]);

        let cp = compute_graph_critical_path(
            &[
                GraphCriticalNodeInput {
                    task_id: "root".into(),
                    weight: 25,
                    finished: false,
                },
                GraphCriticalNodeInput {
                    task_id: "fast-done".into(),
                    weight: 1,
                    finished: true,
                },
                GraphCriticalNodeInput {
                    task_id: "dead-up".into(),
                    weight: 60,
                    finished: true,
                },
                GraphCriticalNodeInput {
                    task_id: "blocked-down".into(),
                    weight: 100,
                    finished: false,
                },
            ],
            &[
                GraphCriticalEdgeInput {
                    from: "root".into(),
                    to: "fast-done".into(),
                    is_dependency: false,
                },
                GraphCriticalEdgeInput {
                    from: "root".into(),
                    to: "dead-up".into(),
                    is_dependency: false,
                },
                GraphCriticalEdgeInput {
                    from: "dead-up".into(),
                    to: "blocked-down".into(),
                    is_dependency: true,
                },
            ],
        );
        assert_eq!(cp.node_ids, vec!["root", "dead-up", "blocked-down"]);
        assert_eq!(cp.edge_keys, vec!["root->dead-up", "dead-up->blocked-down"]);
        assert_eq!(cp.bottleneck_task_id.as_deref(), Some("blocked-down"));

        // Cycle safety: self-loops or cycles never panic or loop infinitely.
        let cyclic = compute_graph_critical_path(
            &[
                GraphCriticalNodeInput { task_id: "a".into(), weight: 25, finished: false },
                GraphCriticalNodeInput { task_id: "b".into(), weight: 40, finished: false },
            ],
            &[
                GraphCriticalEdgeInput { from: "a".into(), to: "b".into(), is_dependency: true },
                GraphCriticalEdgeInput { from: "b".into(), to: "a".into(), is_dependency: true },
            ],
        );
        assert!(!cyclic.node_ids.is_empty());

        assert_eq!(
            format_dead_upstream_cleanup_event_id("audit-12345678"),
            "dead-upstream-cleanup:audit-12345678"
        );
        for rule in DEAD_UPSTREAM_AUDIT_PHASE_TABLE {
            assert!(!rule.condition.is_empty());
            assert!(!rule.action.is_empty());
            assert!(!rule.rationale.is_empty());
        }
        for rule in DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE {
            assert!(!rule.condition.is_empty());
            assert!(!rule.rationale.is_empty());
        }

        for has_audit in [false, true] {
            for audit_live in [false, true] {
                for audit_running in [false, true] {
                    for audit_succeeded in [false, true] {
                        for cleanup_live in [false, true] {
                            for cleanup_succeeded in [false, true] {
                                for cleanup_failed in [false, true] {
                                    let dec = evaluate_dead_upstream_audit_phase(
                                        DeadUpstreamAuditPhaseFacts {
                                            has_audit,
                                            audit_live,
                                            audit_running,
                                            audit_succeeded,
                                            cleanup_live,
                                            cleanup_succeeded,
                                            cleanup_failed,
                                        },
                                    )
                                    .expect("DEAD_UPSTREAM_AUDIT_PHASE_TABLE must be total and unique");
                                    assert!(!dec.label.is_empty());
                                    assert!(!dec.badge_cls.is_empty());
                                    assert!(!dec.cta_label.is_empty());
                                    assert!(!dec.phase.as_str().is_empty());
                                    assert!(
                                        matches!(dec.step1_cls, "" | "is-active" | "is-done" | "is-failed")
                                            && matches!(dec.step2_cls, "" | "is-active" | "is-done" | "is-failed")
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        for audit_succeeded in [false, true] {
            for is_dead_upstream_audit_purpose in [false, true] {
                for already_handed_off in [false, true] {
                    for is_global_project in [false, true] {
                        let _ = evaluate_dead_upstream_cleanup_handoff(
                            DeadUpstreamCleanupHandoffFacts {
                                audit_succeeded,
                                is_dead_upstream_audit_purpose,
                                already_handed_off,
                                is_global_project,
                            },
                        )
                        .expect("DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE must be total and unique");
                    }
                }
            }
        }

        for needs_attention in [false, true] {
            for dead_upstream_blocked in [false, true] {
                for is_pending_review in [false, true] {
                    for is_failed_unclosed in [false, true] {
                        for is_completed in [false, true] {
                            let tier = evaluate_overview_priority_tier(OverviewPriorityTierFacts {
                                needs_attention,
                                dead_upstream_blocked,
                                is_pending_review,
                                is_failed_unclosed,
                                is_completed,
                            })
                            .expect("OVERVIEW_PRIORITY_TIER_TABLE must be total and unique");
                            assert!(!tier.as_str().is_empty());
                            if needs_attention
                                || dead_upstream_blocked
                                || is_pending_review
                                || is_failed_unclosed
                            {
                                assert_eq!(tier, OverviewPriorityTier::Urgent);
                            } else if is_completed {
                                assert_eq!(tier, OverviewPriorityTier::Completed);
                            } else {
                                assert_eq!(tier, OverviewPriorityTier::Running);
                            }
                        }
                    }
                }
            }
        }

        for archived in [false, true] {
            for is_closed in [false, true] {
                for is_terminal in [false, true] {
                    for is_upstream_dep_failure in [false, true] {
                        for ancestor_closed_or_terminal in [false, true] {
                            let awaits = evaluate_downstream_awaits_upstream(
                                DownstreamAwaitsUpstreamFacts {
                                    archived,
                                    is_closed,
                                    is_terminal,
                                    is_upstream_dep_failure,
                                    ancestor_closed_or_terminal,
                                },
                            )
                            .expect("DOWNSTREAM_AWAITS_UPSTREAM_TABLE must be total and unique");
                            if archived || is_closed {
                                assert!(!awaits);
                            } else if !is_terminal {
                                assert!(awaits);
                            } else {
                                assert_eq!(
                                    awaits,
                                    is_upstream_dep_failure && !ancestor_closed_or_terminal
                                );
                            }
                        }
                    }
                }
            }
        }

        let make_snap = |tid: &str, status: TaskStatus, stage: Option<TaskStage>| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": tid,
                "title": tid,
                "directive": "test",
                "status": status,
                "stage": stage,
                "ownerEpoch": 1,
                "turnCount": 0,
                "createdAt": "2026-12-16T00:00:00Z",
                "updatedAt": "2026-12-16T00:00:00Z",
            }))
            .unwrap()
        };
        let mut upstream_dead = make_snap("up-dead", TaskStatus::Stopped, Some(TaskStage::Closed));
        upstream_dead.delivery_outcome = Some(DeliveryOutcome::Rejected);

        let mut failed_child = make_snap("down-fail", TaskStatus::Failed, None);
        failed_child.depends_on = vec!["up-dead".into()];
        failed_child.error = Some(ha_types::TaskErrorInfo {
            code: "upstream_dependency_failed".into(),
            message: "upstream failed".into(),
            retryable: false,
        });

        // Closed ancestor -> failed child is settled history (dead_producer = false)
        let closed_parent = make_snap("p-closed", TaskStatus::Succeeded, Some(TaskStage::Closed));
        failed_child.parent_task_id = Some("p-closed".into());
        let closed_tree = HashMap::from([
            ("up-dead".into(), Arc::new(upstream_dead.clone())),
            ("p-closed".into(), Arc::new(closed_parent)),
            ("down-fail".into(), Arc::new(failed_child.clone())),
        ]);
        let eval_closed =
            evaluate_task_upstream_deps_shared(&failed_child, &closed_tree, false, false);
        assert!(
            !eval_closed.dead_producer,
            "failed child under closed parent must not stay a live deadProducer"
        );

        // IdleYielded ancestor (status=Succeeded, stage=None, deliveryOutcome=handed_off) is NOT terminated!
        let mut yielded_parent = make_snap("p-yielded", TaskStatus::Succeeded, None);
        yielded_parent.delivery_outcome = Some(DeliveryOutcome::HandedOff);
        failed_child.parent_task_id = Some("p-yielded".into());
        let yielded_tree = HashMap::from([
            ("up-dead".into(), Arc::new(upstream_dead)),
            ("p-yielded".into(), Arc::new(yielded_parent)),
            ("down-fail".into(), Arc::new(failed_child.clone())),
        ]);
        let eval_yielded =
            evaluate_task_upstream_deps_shared(&failed_child, &yielded_tree, false, false);
        assert!(
            eval_yielded.dead_producer,
            "IdleYielded leader must NOT suppress unclosed failed child deadProducer alert"
        );
    }
