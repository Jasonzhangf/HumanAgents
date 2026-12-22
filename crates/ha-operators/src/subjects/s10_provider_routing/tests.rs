    use super::*;
    use crate::provider_routing_op::role_routing_key_for_task;
    use ha_types::{ModelEndpointConfig, SubagentRole, TaskSnapshot};
    use pipeline_runtime::ontology::CompositeChip;

    fn mk_candidate(id: &str, kind: &str, model: Option<&str>, models: &[&str]) -> ProviderCandidateSpec {
        ProviderCandidateSpec {
            id: id.to_string(),
            kind: kind.to_string(),
            enabled: true,
            protocol: Some("responses".to_string()),
            base_url: Some("http://127.0.0.1:4444".to_string()),
            model: model.map(ToString::to_string),
            models: models.iter().map(|s| s.to_string()).collect(),
            effort: None,
            prompt_mode: None,
            has_api_key: false,
            oauth_authorized: kind != "codex-oauth",
            circuit_routable: true,
            consecutive_failures: 0,
            circuit_open: false,
            last_error: None,
        }
    }

    fn mk_default_endpoint() -> ModelEndpointConfig {
        ModelEndpointConfig {
            protocol: ProviderProtocol::Responses,
            base_url: String::new(),
            api_key: None,
            model: "gpt-5.4".to_string(),
            timeout_ms: None,
            first_response_timeout_ms: 60_000,
            max_tokens: ha_types::DEFAULT_MAX_OUTPUT_TOKENS,
            extra_headers: BTreeMap::new(),
            reasoning_effort: None,
        }
    }

    fn mk_task(subagent_role: Option<SubagentRole>, provider_id: Option<&str>) -> TaskSnapshot {
        let mut snap: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t-s10",
            "title": "s10 routing",
            "directive": "route",
            "ownerEpoch": 1,
            "status": "queued",
            "turnCount": 0,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z",
        }))
        .expect("valid TaskSnapshot");
        snap.subagent_role = subagent_role;
        snap.provider_id = provider_id.map(ToString::to_string);
        snap
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s10_chips() {
        let sel_insp = s10_provider_select().inspect();
        assert_eq!(
            sel_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateProviderSelectInput", "ResolveProviderEndpointPlan"]
        );
        pipeline_runtime::graph_topology(&sel_insp.graph).unwrap();
        assert_eq!(sel_insp.graph.id, "S10ProviderSelect");

        let fb_insp = s10_provider_failover().inspect();
        assert_eq!(
            fb_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "ValidateProviderFailoverScope",
                "AdjudicateProviderFailoverPlan",
            ]
        );
        pipeline_runtime::graph_topology(&fb_insp.graph).unwrap();
        assert_eq!(fb_insp.graph.id, "S10ProviderFailover");
    }

    #[test]
    fn s10_provider_select_enforces_subagent_role_priority_protocol_and_auth_eligibility() {
        let mut codex = mk_candidate(
            "codex-oauth",
            "codex-oauth",
            Some("gpt-6.2-sol"),
            &["gpt-6.2-sol", "gpt-6.1-terra"],
        );
        codex.oauth_authorized = true;

        let mut anth = mk_candidate(
            "rcc-anthropic",
            "http",
            Some("claude-sonnet-4"),
            &["claude-sonnet-4"],
        );
        anth.protocol = Some("anthropic".to_string());

        let agy = mk_candidate("agy-native", "agy", Some("gemini-4-neon-medium"), &[]);

        // Subagent reviewer (`task_review`) WITHOUT explicit task provider_id resolves role_provider (`codex-oauth`).
        let review_snap = mk_task(Some(SubagentRole::Reviewer), None);
        let review_ctx = ProviderRoutingContext {
            role_defaults: vec![RoleRoutingSpec {
                role_key: "task_review".into(),
                provider: Some("codex-oauth".into()),
                model: Some("gpt-6.1-terra".into()),
                ..Default::default()
            }],
            pool: vec![codex.clone(), anth.clone(), agy.clone()],
            task_role_key: Some(role_routing_key_for_task(&review_snap).to_string()),
            default_provider_id: Some("rcc-anthropic".into()),
            default_model_id: Some("claude-sonnet-4".into()),
            default_endpoint: Some(mk_default_endpoint()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let req = ProviderSelectRequest {
            mode: ProviderSelectMode::TaskTurn,
            is_subagent: review_snap.subagent_role.is_some(),
            provider_id: review_snap.provider_id.as_deref(),
            model_override: review_snap.model_override.as_deref(),
            agent_key: None,
            allow_default_fallback: false,
            require_enabled: true,
            require_auth_and_circuit: false,
        };
        let admitted = s10_provider_select().run(&review_ctx, req).unwrap();
        assert_eq!(admitted.role_key, "task_review");
        assert_eq!(admitted.selected_provider_id, "codex-oauth");
        assert_eq!(admitted.transport_mode, ProviderTransportMode::CodexOauth);
        assert_eq!(admitted.wire_protocol, ProviderProtocol::CodexResponses);
        assert_eq!(admitted.selected_model.as_deref(), Some("gpt-6.1-terra"));
        assert_eq!(admitted.effective_effort.as_deref(), Some("medium"));
        assert!(admitted.requires_oauth_token);
        assert!(admitted.auth_and_probe_routable);

        // A3: Subagent reviewer WITH explicit per-task provider_id/model_override wins over role_provider.
        let mut review_override_snap = mk_task(Some(SubagentRole::Reviewer), Some("rcc-anthropic"));
        review_override_snap.model_override = Some("claude-sonnet-4".into());
        let review_override_admitted = s10_provider_select()
            .run(
                &review_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::TaskTurn,
                    is_subagent: review_override_snap.subagent_role.is_some(),
                    provider_id: review_override_snap.provider_id.as_deref(),
                    model_override: review_override_snap.model_override.as_deref(),
                    agent_key: None,
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap();
        assert_eq!(review_override_admitted.selected_provider_id, "rcc-anthropic");
        assert_eq!(
            review_override_admitted.selected_model.as_deref(),
            Some("claude-sonnet-4")
        );

        // Intake respects tech_master role key and explicit provider_id/model_override.
        let intake_ctx = ProviderRoutingContext {
            role_defaults: vec![RoleRoutingSpec {
                role_key: "tech_master".into(),
                provider: Some("codex-oauth".into()),
                model: Some("gpt-6.2-sol".into()),
                effort: Some("medium".into()),
                ..Default::default()
            }],
            pool: vec![codex.clone(), anth.clone()],
            default_provider_id: Some("codex-oauth".into()),
            default_endpoint: Some(mk_default_endpoint()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let intake_tm = s10_provider_select()
            .run(
                &intake_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::Intake,
                    is_subagent: false,
                    provider_id: None,
                    model_override: None,
                    agent_key: Some("proj-1:tech_master"),
                    allow_default_fallback: false,
                    require_enabled: false,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap();
        assert_eq!(intake_tm.role_key, "tech_master");
        assert_eq!(intake_tm.selected_provider_id, "codex-oauth");

        let intake_override = s10_provider_select()
            .run(
                &intake_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::Intake,
                    is_subagent: false,
                    provider_id: Some("rcc-anthropic"),
                    model_override: Some("claude-sonnet-4"),
                    agent_key: Some("proj-1:tech_master"),
                    allow_default_fallback: false,
                    require_enabled: false,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap();
        assert_eq!(intake_override.selected_provider_id, "rcc-anthropic");
        assert_eq!(
            intake_override.selected_model.as_deref(),
            Some("claude-sonnet-4")
        );

        // AGY transport builds `agy://humanagent?effort=high` for worker default effort.
        let worker_snap = mk_task(Some(SubagentRole::Worker), None);
        let agy_ctx = ProviderRoutingContext {
            pool: vec![agy],
            task_role_key: Some(role_routing_key_for_task(&worker_snap).to_string()),
            default_provider_id: Some("agy-native".into()),
            default_endpoint: Some(mk_default_endpoint()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let agy_admitted = s10_provider_select()
            .run(
                &agy_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::TaskTurn,
                    is_subagent: worker_snap.subagent_role.is_some(),
                    provider_id: worker_snap.provider_id.as_deref(),
                    model_override: worker_snap.model_override.as_deref(),
                    agent_key: None,
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap();
        assert_eq!(agy_admitted.transport_mode, ProviderTransportMode::AgyCli);
        assert_eq!(agy_admitted.wire_protocol, ProviderProtocol::Responses);
        assert_eq!(
            agy_admitted.resolved_base_url.as_deref(),
            Some("agy://humanagent?effort=high")
        );

        // Anthropic wire protocol resolves cleanly.
        let anth_ctx = ProviderRoutingContext {
            pool: vec![anth],
            default_endpoint: Some(mk_default_endpoint()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let anth_admitted = s10_provider_select()
            .run(
                &anth_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::ExplicitCandidate,
                    is_subagent: false,
                    provider_id: Some("rcc-anthropic"),
                    model_override: None,
                    agent_key: None,
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: true,
                },
            )
            .unwrap();
        assert_eq!(anth_admitted.wire_protocol, ProviderProtocol::Anthropic);
        assert_eq!(anth_admitted.transport_mode, ProviderTransportMode::HttpEndpoint);
    }

    #[test]
    fn s10_provider_select_default_pool_and_validation_reject_disabled_or_unauthed() {
        let mut unauthed = mk_candidate("codex-oauth", "codex-oauth", Some("gpt-6.2-sol"), &[]);
        unauthed.oauth_authorized = false;
        let mut disabled = mk_candidate("disabled-http", "http", Some("m1"), &[]);
        disabled.enabled = false;
        let mut rcc = mk_candidate("rcc-responses", "http", Some("gpt-5.4"), &[]);
        rcc.consecutive_failures = 1;
        rcc.last_error = Some("timeout".into());

        let pool_ctx = ProviderRoutingContext {
            pool: vec![unauthed, disabled, rcc.clone()],
            default_endpoint: Some(mk_default_endpoint()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };

        // DefaultPoolOnly picks routable rcc-responses over unauthed codex-oauth & disabled http.
        let def = s10_provider_select()
            .run(
                &pool_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::DefaultPoolOnly,
                    is_subagent: false,
                    provider_id: None,
                    model_override: None,
                    agent_key: None,
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: true,
                },
            )
            .unwrap();
        assert_eq!(def.selected_provider_id, "rcc-responses");

        // RoutingValidation rejects unauthed codex-oauth and disabled provider, warns on degraded rcc.
        let val_err = s10_provider_select()
            .run(
                &pool_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::RoutingValidation,
                    is_subagent: false,
                    provider_id: Some("codex-oauth"),
                    model_override: None,
                    agent_key: None,
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap_err();
        assert!(val_err.contains("尚未完成认证"), "{val_err}");

        let warn_ctx = ProviderRoutingContext {
            pool: vec![rcc],
            default_endpoint: Some(mk_default_endpoint()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let warn_ok = s10_provider_select()
            .run(
                &warn_ctx,
                ProviderSelectRequest {
                    mode: ProviderSelectMode::RoutingValidation,
                    is_subagent: false,
                    provider_id: Some("rcc-responses"),
                    model_override: None,
                    agent_key: None,
                    allow_default_fallback: false,
                    require_enabled: true,
                    require_auth_and_circuit: false,
                },
            )
            .unwrap();
        assert!(warn_ok
            .health_warning
            .as_deref()
            .is_some_and(|w| w.contains("timeout")));
    }

    #[test]
    fn s10_provider_failover_applies_probe_policy_design_block_and_circuit_order() {
        let mut p1 = mk_candidate("p1", "http", Some("m1"), &[]);
        let mut p2 = mk_candidate("p2", "http", Some("m2"), &[]);
        p2.circuit_routable = false;
        p2.circuit_open = true;
        let p3 = mk_candidate("p3", "http", Some("m3"), &[]);
        p1.enabled = true;

        // CEO gets max_probes = 16 and SkipCandidateAndContinue.
        let mut ceo_snap = mk_task(None, Some("p1"));
        ceo_snap.agent_key = Some("global:ceo".into());
        let excluded_p1 = vec!["p1".to_string()];
        let ceo_ctx = ProviderRoutingContext {
            role_defaults: vec![RoleRoutingSpec {
                role_key: "ceo".into(),
                provider: Some("p1".into()),
                fallback_providers: vec!["p2/m2".into(), "p3/m3".into()],
                ..Default::default()
            }],
            pool: vec![p1.clone(), p2.clone(), p3.clone()],
            task_role_key: Some(role_routing_key_for_task(&ceo_snap).to_string()),
            default_provider_id: Some("p1".into()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let ceo_fb = s10_provider_failover()
            .run(
                &ceo_ctx,
                ProviderFailoverRequest {
                    mode: ProviderFailoverMode::TaskRoleFallback,
                    design_member_blocked: ceo_snap.is_design_member(),
                    agent_key: None,
                    exclude_providers: &excluded_p1,
                },
            )
            .unwrap();
        assert_eq!(ceo_fb.max_probes, 16);
        assert_eq!(
            ceo_fb.on_resolve_error,
            FallbackResolutionErrorAction::SkipCandidateAndContinue
        );
        assert_eq!(ceo_fb.candidates.len(), 2);

        // OrderedHealthyTaskChain prioritizes healthy p3 ahead of circuit-open p2.
        let worker_snap = mk_task(Some(SubagentRole::Worker), Some("p1"));
        let worker_ctx = ProviderRoutingContext {
            role_defaults: vec![RoleRoutingSpec {
                role_key: "worker".into(),
                provider: Some("p1".into()),
                fallback_providers: vec!["p2/m2".into(), "p3/m3".into()],
                ..Default::default()
            }],
            pool: vec![p1.clone(), p2.clone(), p3.clone()],
            task_role_key: Some(role_routing_key_for_task(&worker_snap).to_string()),
            default_provider_id: Some("p1".into()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let ordered = s10_provider_failover()
            .run(
                &worker_ctx,
                ProviderFailoverRequest {
                    mode: ProviderFailoverMode::OrderedHealthyTaskChain,
                    design_member_blocked: worker_snap.is_design_member(),
                    agent_key: None,
                    exclude_providers: &excluded_p1,
                },
            )
            .unwrap();
        assert_eq!(ordered.max_probes, 1);
        assert_eq!(
            ordered.on_resolve_error,
            FallbackResolutionErrorAction::ReturnError
        );
        assert_eq!(ordered.candidates.len(), 2);
        assert_eq!(ordered.candidates[0].provider_id, "p3");
        assert!(ordered.candidates[0].auth_and_probe_routable);
        assert_eq!(ordered.candidates[1].provider_id, "p2");
        assert!(!ordered.candidates[1].auth_and_probe_routable);

        // Global default fallback is used by TaskRoleFallback when role has no explicit fallback,
        // and is OVERRIDDEN (not appended) when a role sets its own fallback.
        let default_fb_only_ctx = ProviderRoutingContext {
            global_fallback_providers: vec!["p3/m3".into()],
            role_defaults: vec![RoleRoutingSpec {
                role_key: "explicit".into(),
                provider: Some("p1".into()),
                ..Default::default()
            }],
            pool: vec![p1.clone(), p2.clone(), p3.clone()],
            task_role_key: Some("explicit".into()),
            default_provider_id: Some("p1".into()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let default_fb_out = s10_provider_failover()
            .run(
                &default_fb_only_ctx,
                ProviderFailoverRequest {
                    mode: ProviderFailoverMode::TaskRoleFallback,
                    design_member_blocked: false,
                    agent_key: None,
                    exclude_providers: &excluded_p1,
                },
            )
            .unwrap();
        assert_eq!(default_fb_out.candidates.len(), 1);
        assert_eq!(default_fb_out.candidates[0].provider_id, "p3");
        assert_eq!(default_fb_out.candidates[0].model.as_deref(), Some("m3"));

        let role_overrides_default_ctx = ProviderRoutingContext {
            global_fallback_providers: vec!["p3/m3".into()],
            role_defaults: vec![RoleRoutingSpec {
                role_key: "worker".into(),
                provider: Some("p1".into()),
                fallback_provider: Some("p2".into()),
                fallback_model: Some("m2".into()),
                failover_strategy: Some("on_failure".into()),
                ..Default::default()
            }],
            pool: vec![p1.clone(), p2.clone(), p3.clone()],
            task_role_key: Some("worker".into()),
            default_provider_id: Some("p1".into()),
            provider_mode: "rcc".into(),
            ..Default::default()
        };
        let role_override_out = s10_provider_failover()
            .run(
                &role_overrides_default_ctx,
                ProviderFailoverRequest {
                    mode: ProviderFailoverMode::OrderedHealthyTaskChain,
                    design_member_blocked: false,
                    agent_key: None,
                    exclude_providers: &excluded_p1,
                },
            )
            .unwrap();
        assert_eq!(
            role_override_out
                .candidates
                .iter()
                .map(|c| c.provider_id.as_str())
                .collect::<Vec<_>>(),
            vec!["p2"],
            "role fallback must override global default fallback instead of appending it"
        );

        // Design member tasks are strictly isolated from failover.
        let mut design_snap = mk_task(None, Some("p1"));
        design_snap.agent_key = Some("design:sess-1:m1".into());
        let design_ctx = ProviderRoutingContext {
            global_fallback_providers: vec!["p3/m3".into()],
            pool: vec![p1, p2, p3],
            task_role_key: Some(role_routing_key_for_task(&design_snap).to_string()),
            ..Default::default()
        };
        let design_fb = s10_provider_failover()
            .run(
                &design_ctx,
                ProviderFailoverRequest {
                    mode: ProviderFailoverMode::OrderedHealthyTaskChain,
                    design_member_blocked: design_snap.is_design_member(),
                    agent_key: None,
                    exclude_providers: &[],
                },
            )
            .unwrap();
        assert!(design_fb.design_member_blocked);
        assert!(design_fb.candidates.is_empty());
    }

    #[test]
    fn fallback_probe_policy_table_rejects_conflicts_and_no_match() {
        let mut conflicting = FALLBACK_PROBE_POLICY_TABLE.to_vec();
        conflicting.push(FallbackProbePolicyRule {
            role_key: "ceo",
            max_probes: 2,
            on_resolve_error: FallbackResolutionErrorAction::ReturnError,
        });
        assert_eq!(
            resolve_fallback_probe_policy_with_rules(&conflicting, "ceo"),
            Err("TABLE_RULE_AMBIGUOUS")
        );
        assert_eq!(
            resolve_fallback_probe_policy_with_rules(&[], "ceo"),
            Err("TABLE_NO_MATCH")
        );
    }

    #[test]
    fn provider_congestion_tables_and_chips_are_exhaustive_and_compact() {
        assert!(core::mem::size_of::<ProviderCongestionGateRequest>() <= 96);
        assert!(core::mem::size_of::<AdmittedProviderCongestionGate>() <= 96);
        assert!(core::mem::size_of::<ProviderCongestionFeedbackRequest>() <= 96);
        assert!(core::mem::size_of::<ClassifiedProviderCongestionSignal>() <= 96);
        assert!(core::mem::size_of::<AdmittedProviderCongestionFeedback>() <= 96);

        // Gate table: all 4 combinations of (cooldown_active, slot_exhausted)
        for cooldown_active in [false, true] {
            for slot_exhausted in [false, true] {
                let d = evaluate_provider_congestion_gate(
                        ProviderCongestionGateRequest {
                            congestion: ProviderCongestionState {
                                level: if cooldown_active || slot_exhausted { 2 } else { 0 },
                                recovery_success_streak: 0,
                                cooldown_until_ms: if cooldown_active { 5_000 } else { 1_000 },
                                max_inflight_cap: if slot_exhausted { 1 } else { 0 },
                            },
                            inflight: usize::from(slot_exhausted),
                            now_ms: 2_000,
                            stagger_ms: 300,
                        },
                    )
                    .unwrap();
                let expected = if cooldown_active {
                    AdmittedProviderCongestionGate::WaitCooldown { wait_ms: 3_300 }
                } else if slot_exhausted {
                    AdmittedProviderCongestionGate::WaitInflightSlot
                } else {
                    AdmittedProviderCongestionGate::Admit
                };
                assert_eq!(d, expected);
            }
        }

        // Signal table: all 11 ErrorKinds + is_success=true
        let all_kinds = [
            ErrorKind::Aborted,
            ErrorKind::StreamDecode,
            ErrorKind::StreamIdleTimeout,
            ErrorKind::HeaderTimeout,
            ErrorKind::RateLimited,
            ErrorKind::Network,
            ErrorKind::Upstream5xx,
            ErrorKind::Client4xx,
            ErrorKind::NonRetryableConfig,
            ErrorKind::ToolFailure,
            ErrorKind::Unknown,
        ];
        for kind in all_kinds {
            let out = s10_provider_congestion_feedback()
                .run(
                    &DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
                    ProviderCongestionFeedbackRequest {
                        prev_state: ProviderCongestionState::default(),
                        is_success: false,
                        error_kind: kind,
                        attempt: 1,
                        base_delay_ms: 2_000,
                        now_ms: 1_000,
                        jitter_seed: 20,
                    },
                )
                .unwrap();
            let expect_cong = matches!(
                kind,
                ErrorKind::RateLimited
                    | ErrorKind::HeaderTimeout
                    | ErrorKind::StreamIdleTimeout
                    | ErrorKind::Upstream5xx
                    | ErrorKind::StreamDecode
            );
            assert_eq!(out.next_state.level, u32::from(expect_cong));
            assert!(!out.notify_waiters);
        }
        let streak_only = s10_provider_congestion_feedback()
            .run(
                &DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
                ProviderCongestionFeedbackRequest {
                    prev_state: ProviderCongestionState {
                        level: 1,
                        recovery_success_streak: 0,
                        cooldown_until_ms: 5_000,
                        max_inflight_cap: 6,
                    },
                    is_success: true,
                    error_kind: ErrorKind::Unknown,
                    attempt: 0,
                    base_delay_ms: 0,
                    now_ms: 6_000,
                    jitter_seed: 0,
                },
            )
            .unwrap();
        assert_eq!(streak_only.next_state.level, 1);
        assert_eq!(streak_only.next_state.recovery_success_streak, 1);
        assert_eq!(streak_only.next_state.max_inflight_cap, 6);
        assert!(!streak_only.notify_waiters);

        let recover = s10_provider_congestion_feedback()
            .run(
                &DEFAULT_S10_PROVIDER_CONGESTION_POLICY_TABLE,
                ProviderCongestionFeedbackRequest {
                    prev_state: ProviderCongestionState {
                        level: 1,
                        recovery_success_streak: 7,
                        cooldown_until_ms: 5_000,
                        max_inflight_cap: 6,
                    },
                    is_success: true,
                    error_kind: ErrorKind::Unknown,
                    attempt: 0,
                    base_delay_ms: 0,
                    now_ms: 6_000,
                    jitter_seed: 0,
                },
            )
            .unwrap();
        assert_eq!(recover.next_state.level, 0);
        assert_eq!(recover.next_state.recovery_success_streak, 0);
        assert_eq!(recover.next_state.max_inflight_cap, 0);
        assert!(recover.notify_waiters);
    }

    #[test]
    fn s10_single_turn_transport_and_primary_entry_policy_cover_all_routes() {
        assert_eq!(
            resolve_single_turn_transport("agy://native?effort=medium").unwrap(),
            SingleTurnTransportRoute::AgyCli {
                prompt_mode: "native".to_string(),
                effort: Some("medium".to_string()),
            }
        );
        assert_eq!(
            resolve_single_turn_transport("pi://humanagent?effort=high").unwrap(),
            SingleTurnTransportRoute::PiCli {
                prompt_mode: "humanagent".to_string(),
                effort: Some("high".to_string()),
            }
        );
        assert_eq!(
            resolve_single_turn_transport("http://127.0.0.1:4444").unwrap(),
            SingleTurnTransportRoute::HttpCodec
        );
        assert_eq!(
            resolve_single_turn_transport("https://chatgpt.com/backend-api").unwrap(),
            SingleTurnTransportRoute::HttpCodec
        );
        assert!(matches!(
            resolve_single_turn_transport("ftp://bad.example").unwrap(),
            SingleTurnTransportRoute::RejectInvalidEndpoint { .. }
        ));
        assert!(matches!(
            resolve_single_turn_transport("   ").unwrap(),
            SingleTurnTransportRoute::RejectInvalidEndpoint { .. }
        ));

        assert_eq!(
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: true,
                is_design_pinned: false,
            })
            .unwrap(),
            PrimaryTurnEntryAction::UseResolvedPrimary
        );
        assert_eq!(
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: true,
                is_design_pinned: true,
            })
            .unwrap(),
            PrimaryTurnEntryAction::UseResolvedPrimary
        );
        assert_eq!(
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: false,
                is_design_pinned: false,
            })
            .unwrap(),
            PrimaryTurnEntryAction::FallbackOnPrimaryUnavailable
        );
        assert_eq!(
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: false,
                is_design_pinned: true,
            })
            .unwrap(),
            PrimaryTurnEntryAction::FailDesignPinnedUnavailable
        );
    }
