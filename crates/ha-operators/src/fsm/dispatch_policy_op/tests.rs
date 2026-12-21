use super::*;


    #[test]
    fn admission_table_enforces_contract_3_and_ablates_fuzzy_or_synonym_fallbacks() {
        for task_kind in [
            TaskKind::Simple,
            TaskKind::Fast,
            TaskKind::Search,
            TaskKind::Debug,
            TaskKind::Coding,
            TaskKind::Work,
        ] {
            let defaults = appsdk_table_engine::decide(&(SWARM_DISPATCH_ADMISSION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::All, |__r| { let row = *__r; {
                row.task_kind == task_kind && row.default_for_task_kind
            } }, |__r| Ok(*__r)).unwrap_or_default().into_iter();
            assert_eq!(
                defaults.count(),
                1,
                "{task_kind:?} must have one default admission row"
            );
            assert_eq!(lookup_admission_by_task_kind(task_kind).task_kind, task_kind);
        }

        // Lightweight kinds require zero archive
        for k in ["simple", "fast", "search", "discussion"] {
            let row = evaluate_dispatch_kind_admission(Some(k), None, None, None, None)
                .expect("lightweight kind must be admitted");
            assert!(!row.archive_requirement.requires_archive());
        }
        // Engineering kinds default to optional archive association and conditional review
        for k in ["bug", "debug", "feature", "dev", "work", "coding"] {
            let row = evaluate_dispatch_kind_admission(Some(k), None, None, None, None)
                .expect("engineering kind must parse");
            assert!(!row.archive_requirement.requires_archive());
            assert_eq!(
                row.review_policy,
                DispatchReviewPolicy::RequiredOnEngineeringDelivery
            );
        }
        // Missing top-level kind defaults to work; fuzzy "task" and legacy synonyms MUST fail closed
        let defaulted = evaluate_dispatch_kind_admission(None, None, None, None, None)
            .expect("missing taskKind must default to work");
        assert_eq!(defaulted.task_kind, TaskKind::Work);
        assert!(evaluate_dispatch_kind_admission(Some("task"), None, None, None, None).is_err());
        assert!(evaluate_dispatch_kind_admission(Some("unknown"), None, None, None, None).is_err());
        assert_eq!(resolve_gate_tier_task_kind(Some("small")), None);
        assert_eq!(resolve_gate_tier_task_kind(Some("fast")), Some(TaskKind::Fast));

        // Strict role parsing rejects synonym fallbacks ("implementer", "leader") and unknown roles
        assert!(parse_swarm_spawn_role_strict(Some("implementer")).is_err());
        assert!(parse_swarm_spawn_role_strict(Some("leader")).is_err());
        assert!(parse_swarm_spawn_role_strict(Some("bogus")).is_err());
        assert_eq!(
            parse_swarm_spawn_role_strict(Some("worker")).unwrap(),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Worker))
        );
    }

    #[test]
    fn role_topology_enforces_explicit_handoff_only_and_implicit_sole_swarm_leader() {
        // Explicit redundant role on same-project handoff still routes directly to p1:implicit leader
        for role in [None, Some("worker"), Some("lead")] {
            assert_eq!(
                evaluate_swarm_role_and_target_admission(
                    "p1:explicit",
                    None,
                    false,
                    Some("p1"),
                    None,
                    role,
                )
                .unwrap(),
                SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                    project_id: "p1".into(),
                    implicit_leader_key: "p1:implicit".into(),
                }
            );
        }

        // Implicit spawning nested lead -> rejected; spawning worker/reviewer -> allowed
        assert!(evaluate_swarm_role_and_target_admission(
            "p1:implicit",
            None,
            false,
            Some("p1"),
            None,
            Some("lead"),
        )
        .is_err());
        assert_eq!(
            evaluate_swarm_role_and_target_admission(
                "p1:implicit",
                None,
                false,
                Some("p1"),
                None,
                Some("reviewer"),
            )
            .unwrap(),
            SwarmTopologyRoute::SameProjectSpawnSubagent {
                project_id: "p1".into(),
                assignee_agent_key: "p1:implicit".into(),
                subagent_role: SubagentRole::Reviewer,
            }
        );

        // Cross-project: CEO -> p2:implicit rejected; CEO -> p2:explicit allowed
        assert!(evaluate_swarm_role_and_target_admission(
            "global:ceo",
            None,
            false,
            Some("global"),
            Some("p2:implicit"),
            None,
        )
        .is_err());
        assert_eq!(
            evaluate_swarm_role_and_target_admission(
                "global:ceo",
                None,
                false,
                Some("global"),
                Some("p2:explicit"),
                None,
            )
            .unwrap(),
            SwarmTopologyRoute::CrossProjectToTargetExplicit {
                target_project_id: "p2".into(),
                target_explicit_key: "p2:explicit".into(),
            }
        );
    }

    #[test]
    fn collab_delivery_event_id_uses_stable_event_identity_never_directive_hash() {
        assert_eq!(
            resolve_collab_delivery_event_id(Some("evt-101"), "comm_send", None).as_deref(),
            Some("event:evt-101")
        );
        assert_ne!(
            resolve_collab_delivery_event_id(Some("evt-101"), "comm_send", None),
            resolve_collab_delivery_event_id(Some("evt-102"), "comm_send", None)
        );
        assert_eq!(
            resolve_collab_delivery_event_id(None, "comm_send", None),
            None,
            "unkeyed collaboration deliveries must never hash directive text or conflate distinct events"
        );
        let dp = DispatchPurpose {
            kind: DispatchPurposeKind::WakeupRelay,
            source_task_id: Some("task-src-1".into()),
            target_id: Some("tkt-1".into()),
            scope_ids: Vec::new(),
        };
        assert_eq!(
            resolve_collab_delivery_event_id(None, "ticket_wakeup", Some(&dp)),
            None,
            "WakeupRelay without producer event sequence MUST NOT conflate multi-round reopens on (source_task_id, target_id)"
        );
        let ev1 = build_collab_delivery_event_id("ticket_wakeup", "p2:explicit", "tkt-1", "10");
        let ev2 = build_collab_delivery_event_id("ticket_wakeup", "p2:explicit", "tkt-1", "25");
        assert_eq!(
            resolve_collab_delivery_event_id(Some(&ev1), "ticket_wakeup", Some(&dp)).as_deref(),
            Some("ev:ticket_wakeup:p2:explicit:tkt-1:10")
        );
        assert_ne!(
            resolve_collab_delivery_event_id(Some(&ev1), "ticket_wakeup", Some(&dp)),
            resolve_collab_delivery_event_id(Some(&ev2), "ticket_wakeup", Some(&dp))
        );
    }

    #[test]
    fn dispatch_plan_tables_are_exhaustive_and_unique_via_appsdk_table_engine() {
        let scopes = [
            DispatchScopeKind::CrossProjectToExplicit,
            DispatchScopeKind::SameProjectToImplicitLeader,
            DispatchScopeKind::SameProjectReadonlySubagent,
            DispatchScopeKind::SameProjectWorkerSubagent,
        ];
        let modes = [
            DispatchDeliveryMode::Parallel,
            DispatchDeliveryMode::Queue,
            DispatchDeliveryMode::Steer,
        ];
        for scope in scopes {
            for mode in modes {
                for has_explicit_bug_ids in [false, true] {
                    for has_explicit_ticket in [false, true] {
                        for has_inheritable_parent_ticket in [false, true] {
                            for has_explicit_worktree_cwd in [false, true] {
                                for has_parent_worktree_cwd in [false, true] {
                                    for has_requested_write_scope in [false, true] {
                                        for role_has_configured_provider in [false, true] {
                                            for has_explicit_provider_id in [false, true] {
                                                for has_live_steer_target in [false, true] {
                                                    for deferred in [false, true] {
                                                        for has_reusable_implicit_for_ticket in [false, true] {
                                                            for has_dependencies in [false, true] {
                                                                for caller_is_shared_main_session in [false, true] {
                                                                    let facts = TaskCreateDispatchFacts {
                                                                        scope,
                                                                        caller_is_shared_main_session,
                                                                        task_kind_source: TaskKindSource::ExplicitTaskKind,
                                                                        delivery_mode: mode,
                                                                        has_explicit_bug_ids,
                                                                        has_explicit_ticket,
                                                                        has_inheritable_parent_ticket,
                                                                        has_explicit_worktree_cwd,
                                                                        has_parent_worktree_cwd,
                                                                        has_requested_write_scope,
                                                                        role_has_configured_provider,
                                                                        has_explicit_provider_id,
                                                                        has_live_steer_target,
                                                                        deferred,
                                                                        has_reusable_implicit_for_ticket,
                                                                        has_dependencies,
                                                                    };
                                                                    let plan = evaluate_task_create_dispatch_plan(facts)
                                                                        .unwrap_or_else(|e| panic!("facts {facts:?} failed: {e}"));
                                                                    if scope == DispatchScopeKind::SameProjectToImplicitLeader {
                                                                        let expected_parent = if caller_is_shared_main_session {
                                                                            ParentBindingPolicy::DetachedPeerFromSharedSession
                                                                        } else {
                                                                            ParentBindingPolicy::BindSameProjectParent
                                                                        };
                                                                        assert_eq!(plan.parent_binding, expected_parent);
                                                                    }
                                                                    if scope == DispatchScopeKind::CrossProjectToExplicit {
                                                                        assert!(
                                                                            matches!(
                                                                                plan.dependency_policy,
                                                                                DependencyPolicy::PreserveExplicit
                                                                                    | DependencyPolicy::PreserveAndAppendQueueOrder
                                                                            ),
                                                                            "cross-project delegation must preserve dependencies"
                                                                        );
                                                                    }
                                                                    if scope == DispatchScopeKind::SameProjectWorkerSubagent
                                                                        && !has_explicit_worktree_cwd
                                                                        && has_parent_worktree_cwd
                                                                    {
                                                                        assert_eq!(plan.workspace_source, WorkspaceSource::InheritParentWorktree);
                                                                        assert_eq!(plan.write_scope_policy, WriteScopePolicy::KeepSoftHint);
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn task_kind_source_table_rejects_parent_vs_explicit_and_gate_tier_conflicts() {
        // Worker under Debug parent passing another engineering kind ("feature") or lightweight ("search")
        // is internally managed and inherits parent's TaskKind rather than rejecting the model call.
        for raw_kind in ["feature", "search"] {
            let worker_inherited = evaluate_dispatch_kind_admission_with_source(
                Some(raw_kind),
                None,
                Some(SubagentRole::Worker),
                Some(TaskKind::Debug),
                None,
            )
            .expect("worker subtask taskKind under engineering parent must resolve internally");
            assert_eq!(worker_inherited.source, TaskKindSource::ParentTaskKind);
            assert_eq!(worker_inherited.admission.task_kind, TaskKind::Debug);
        }

        // Worker under Fast parent with explicit engineering "debug" -> privilege escalation MUST still fail closed
        let coupling_conflict = evaluate_dispatch_kind_admission_with_source(
            Some("debug"),
            None,
            Some(SubagentRole::Worker),
            Some(TaskKind::Fast),
            None,
        );
        assert!(coupling_conflict.is_err());
        assert!(coupling_conflict.unwrap_err().contains("三层类别耦合拒绝"));

        // Read-only Reviewer/Auditor passing any valid taskKind under engineering parent
        // resolves internally to Search via SubagentRoleDefault instead of rejecting.
        let reviewer_managed = evaluate_dispatch_kind_admission_with_source(
            Some("debug"),
            None,
            Some(SubagentRole::Reviewer),
            Some(TaskKind::Debug),
            None,
        )
        .expect("readonly reviewer taskKind must resolve internally to Search");
        assert_eq!(reviewer_managed.source, TaskKindSource::SubagentRoleDefault);
        assert_eq!(reviewer_managed.admission.task_kind, TaskKind::Search);

        let auditor_managed = evaluate_dispatch_kind_admission_with_source(
            Some("feature"),
            None,
            Some(SubagentRole::Auditor),
            Some(TaskKind::Coding),
            None,
        )
        .expect("readonly auditor taskKind must resolve internally to Search");
        assert_eq!(auditor_managed.source, TaskKindSource::SubagentRoleDefault);
        assert_eq!(auditor_managed.admission.task_kind, TaskKind::Search);

        // Legacy/removed role "planner" must fail closed rather than defaulting silently.
        assert!(parse_swarm_spawn_role_strict(Some("planner")).is_err());

        // Matching explicit kind on Worker ("bug" -> TaskKind::Debug matches parent Debug) -> allowed
        let matching = evaluate_dispatch_kind_admission_with_source(
            Some("bug"),
            None,
            Some(SubagentRole::Worker),
            Some(TaskKind::Debug),
            None,
        )
        .expect("matching explicit taskKind must succeed");
        assert_eq!(matching.source, TaskKindSource::ExplicitTaskKind);
        assert_eq!(matching.admission.task_kind, TaskKind::Debug);

        // Explicit taskKind takes precedence over legacy gateTier alias without conflict error
        let gt_precedence = evaluate_dispatch_kind_admission_with_source(
            Some("debug"),
            Some("fast"),
            None,
            None,
            None,
        )
        .expect("taskKind must override legacy gateTier alias");
        assert_eq!(gt_precedence.source, TaskKindSource::ExplicitTaskKind);
        assert_eq!(gt_precedence.admission.task_kind, TaskKind::Debug);

        // Same-project Bug and Feature archives both satisfy engineering kinds
        let eng_adm = lookup_admission_by_task_kind(TaskKind::Debug);
        let feat_ok = validate_dispatch_archive_facts(
            "p1",
            eng_adm,
            &[DispatchBugFact {
                bug_id: "FEAT-p1-1".into(),
                project_id: "p1".into(),
                kind: BugKind::Feature,
                is_closed_like: false,
            }],
            &[],
        )
        .expect("same-project Feature archive must satisfy debug/bug dispatch");
        assert_eq!(feat_ok, vec!["FEAT-p1-1".to_string()]);
    }

    #[test]
    fn dispatch_plan_tables_explicitly_reject_ambiguous_rule_conflicts() {
        let mut conflicting_kind_rules = TASK_KIND_SOURCE_TABLE.to_vec();
        conflicting_kind_rules.push(TASK_KIND_SOURCE_TABLE[1]);
        let kind_err = evaluate_dispatch_kind_admission_with_source_using_table(
            Some("fast"),
            None,
            None,
            None,
            None,
            &conflicting_kind_rules,
        )
        .unwrap_err();
        assert!(
            kind_err.contains("TABLE_RULE_AMBIGUOUS"),
            "conflicting TASK_KIND_SOURCE_TABLE rows must return explicit ambiguity error: {kind_err}"
        );

        let mut conflicting_dep_rules = DEPENDENCY_POLICY_TABLE.to_vec();
        conflicting_dep_rules.push(DependencyPolicyRule {
            scope: Some(DispatchScopeKind::CrossProjectToExplicit),
            delivery_mode: DispatchDeliveryMode::Parallel,
            policy: DependencyPolicy::PreserveAndAppendQueueOrder,
        });
        let tables = TaskCreateDispatchTables {
            dependency_rules: &conflicting_dep_rules,
            ..Default::default()
        };
        let facts = TaskCreateDispatchFacts {
            scope: DispatchScopeKind::CrossProjectToExplicit,
            caller_is_shared_main_session: false,
            task_kind_source: TaskKindSource::ExplicitTaskKind,
            delivery_mode: DispatchDeliveryMode::Parallel,
            has_explicit_bug_ids: false,
            has_explicit_ticket: false,
            has_inheritable_parent_ticket: false,
            has_explicit_worktree_cwd: false,
            has_parent_worktree_cwd: false,
            has_requested_write_scope: false,
            role_has_configured_provider: false,
            has_explicit_provider_id: false,
            has_live_steer_target: false,
            deferred: false,
            has_reusable_implicit_for_ticket: false,
            has_dependencies: true,
        };
        let plan_err = evaluate_task_create_dispatch_plan_with_tables(facts, &tables).unwrap_err();
        assert!(
            plan_err.contains("TABLE_RULE_AMBIGUOUS"),
            "conflicting DEPENDENCY_POLICY_TABLE rows must be explicitly rejected: {plan_err}"
        );
    }

    #[test]
    fn bug_2026_1220_explicit_and_ceo_reject_same_project_reviewer_and_auditor_no_lead_downgrade() {
        for (caller, proj) in [("p1:explicit", "p1"), ("global:ceo", "global")] {
            for role in ["reviewer", "auditor"] {
                let err = evaluate_swarm_role_and_target_admission(
                    caller,
                    None,
                    false,
                    Some(proj),
                    None,
                    Some(role),
                )
                .unwrap_err();
                assert!(
                    err.contains("swarm.send"),
                    "caller={caller} role={role} must fail closed and guide to swarm.send: {err}"
                );
                assert!(
                    err.contains("禁止直接指定内部只读角色"),
                    "caller={caller} role={role} must explain rejection reason: {err}"
                );
            }
        }

        // Backward-compatible Explicit handoff roles remain unchanged
        for role in [None, Some("lead"), Some("worker")] {
            assert_eq!(
                evaluate_swarm_role_and_target_admission(
                    "p1:explicit",
                    None,
                    false,
                    Some("p1"),
                    None,
                    role,
                )
                .unwrap(),
                SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
                    project_id: "p1".into(),
                    implicit_leader_key: "p1:implicit".into(),
                }
            );
        }

        // Implicit Lead can still spawn reviewer, auditor, worker, and tech_master subagents
        for (raw, expected) in [
            ("reviewer", SubagentRole::Reviewer),
            ("auditor", SubagentRole::Auditor),
            ("worker", SubagentRole::Worker),
            ("tech_master", SubagentRole::TechMaster),
        ] {
            assert_eq!(
                evaluate_swarm_role_and_target_admission(
                    "p1:implicit",
                    None,
                    false,
                    Some("p1"),
                    None,
                    Some(raw),
                )
                .unwrap(),
                SwarmTopologyRoute::SameProjectSpawnSubagent {
                    project_id: "p1".into(),
                    assignee_agent_key: "p1:implicit".into(),
                    subagent_role: expected,
                }
            );
        }

        // Verify SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE is disjoint & exhaustive
        let classes = [
            SameProjectSwarmCallerClass::ExplicitOrCeo,
            SameProjectSwarmCallerClass::Implicit,
            SameProjectSwarmCallerClass::TechMasterDirect,
            SameProjectSwarmCallerClass::Other,
        ];
        let roles = [
            None,
            Some(RequestedSwarmRole::Lead),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Worker)),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer)),
            Some(RequestedSwarmRole::Subagent(SubagentRole::Auditor)),
            Some(RequestedSwarmRole::Subagent(SubagentRole::TechMaster)),
        ];
        for caller_class in classes {
            for requested_role in roles {
                let matched = appsdk_table_engine::find_rule(
                    SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE,
                    |r| {
                        r.caller_class == caller_class
                            && r.requested_role
                                .is_none_or(|expected| expected == requested_role)
                    },
                )
                .expect("SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE rules must be disjoint");
                assert!(
                    matched.is_some(),
                    "SAME_PROJECT_SWARM_ROLE_ADMISSION_TABLE missing rule for ({caller_class:?}, {requested_role:?})"
                );
            }
        }
    }
