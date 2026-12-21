// @chip:circuit-pure
use pipeline_runtime::operators::{cmp, mux};
use super::*;

// ---------------------------------------------------------------------------
// 2. S10ProviderFailoverChip:
//    ValidateProviderFailoverScope -> AdjudicateProviderFailoverPlan
// ---------------------------------------------------------------------------

/// Step 1 (`s10_provider_failover`): validates scope, resolves `role_key`, and enforces
/// `design:` member isolation.
fn validate_provider_failover_scope<'a>(
    ctx: &ProviderRoutingContext,
    req: ProviderFailoverRequest<'a>,
) -> Result<ValidatedProviderFailover, String> {
    let (role_key, design_member_blocked) = mux::mux2_lazy(
        cmp::eq(req.mode, ProviderFailoverMode::OrderedHealthyIntakeChain),
        (),
        |_| -> Result<(String, bool), String> {
            let agent_key = clean_opt(req.agent_key)
                .ok_or_else(|| "agentKey must not be empty for intake failover".to_string())?;
            let rk = mux::mux2(
                cmp::eq(
                    ConsoleAgentRole::from_agent_key(&agent_key),
                    ConsoleAgentRole::Ceo,
                ),
                "ceo",
                "explicit",
            );
            Ok((rk.to_string(), false))
        },
        |_| -> Result<(String, bool), String> {
            let rk = clean_opt(ctx.task_role_key.as_deref()).ok_or_else(|| {
                "task_role_key is required in ProviderRoutingContext for task failover".to_string()
            })?;
            Ok((rk, req.design_member_blocked))
        },
    )?;

    Ok(ValidatedProviderFailover {
        mode: req.mode,
        role_key,
        design_member_blocked,
        exclude_providers: req.exclude_providers.to_vec(),
    })
}

/// Step 2 (`s10_provider_failover`): evaluates `FALLBACK_PROBE_POLICY_TABLE` and builds
/// the ordered failover candidate list via `resolve_next_fallback_provider_spec` or
/// `resolve_ordered_fallback_chain`.
fn adjudicate_provider_failover_plan(
    ctx: &ProviderRoutingContext,
    validated: ValidatedProviderFailover,
) -> Result<AdmittedProviderFailover, String> {
    let probe_policy = resolve_fallback_probe_policy(&validated.role_key)
        .map_err(|code| format!("fallback probe policy table error: {code}"))?;

    mux::mux2_lazy(
        validated.design_member_blocked,
        (ctx, validated, probe_policy),
        |(_ctx, validated, probe_policy)| {
            Ok(AdmittedProviderFailover {
                mode: validated.mode,
                role_key: validated.role_key,
                design_member_blocked: true,
                max_probes: probe_policy.max_probes,
                on_resolve_error: probe_policy.on_resolve_error,
                candidates: Vec::new(),
            })
        },
        |(ctx, validated, probe_policy)| {
            let defaults_map = to_subagent_defaults_map(&ctx.role_defaults);
            let pool_map = to_pool_map(&ctx.pool);
            let candidates = mux::mux2_lazy(
                cmp::eq(validated.mode, ProviderFailoverMode::TaskRoleFallback),
                (ctx, &validated, &probe_policy),
                |(ctx, validated, probe_policy)| {
                    let mut tried: HashSet<String> = validated
                        .exclude_providers
                        .iter()
                        .map(|p| canonical_provider_id(p).to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    let mut list = Vec::new();
                    for _ in 0..probe_policy.max_probes {
                        let Some((fb_provider, fb_model)) = resolve_next_fallback_provider_spec(
                            &validated.role_key,
                            &tried,
                            &defaults_map,
                            &pool_map,
                            ctx.clean_default_provider_id(),
                            ctx.clean_default_model_id(),
                        ) else {
                            break;
                        };
                        tried.insert(canonical_provider_id(&fb_provider).to_string());
                        let routable = lookup_pool_spec(&ctx.pool, &fb_provider).is_some_and(
                            |spec| {
                                is_candidate_auth_and_probe_routable(
                                    spec,
                                    ctx.effective_provider_mode(),
                                )
                            },
                        );
                        list.push(ProviderFailoverCandidate {
                            provider_id: fb_provider,
                            model: fb_model,
                            auth_and_probe_routable: routable,
                        });
                    }
                    list
                },
                |(ctx, validated, _probe_policy)| {
                    const SYNTHETIC_NOW_MS: u64 = 10_000;
                    let mut health_map: BTreeMap<String, ProviderHealthState> = BTreeMap::new();
                    for spec in &ctx.pool {
                        mux::mux2_lazy(
                            !spec.circuit_routable,
                            (),
                            |_| {
                                let canon = canonical_provider_id(&spec.id).to_string();
                                let mut h = ProviderHealthState::new(&canon);
                                h.circuit = CircuitState::Open;
                                h.last_probe_at_ms = Some(1_000);
                                h.cooldown_until_ms = Some(60_000);
                                health_map.insert(canon, h);
                            },
                            |_| {},
                        );
                    }
                    let chain = resolve_ordered_fallback_chain(
                        &validated.role_key,
                        &validated.exclude_providers,
                        &defaults_map,
                        &pool_map,
                        &ctx.global_fallback_providers,
                        ctx.clean_default_provider_id(),
                        ctx.clean_default_model_id(),
                        &health_map,
                        SYNTHETIC_NOW_MS,
                    );
                    chain
                        .into_iter()
                        .map(|(provider_id, model)| {
                            let routable = lookup_pool_spec(&ctx.pool, &provider_id).is_some_and(
                                |spec| {
                                    is_candidate_auth_and_probe_routable(
                                        spec,
                                        ctx.effective_provider_mode(),
                                    )
                                },
                            );
                            ProviderFailoverCandidate {
                                provider_id,
                                model,
                                auth_and_probe_routable: routable,
                            }
                        })
                        .collect()
                },
            );
            Ok(AdmittedProviderFailover {
                mode: validated.mode,
                role_key: validated.role_key,
                design_member_blocked: false,
                max_probes: probe_policy.max_probes,
                on_resolve_error: probe_policy.on_resolve_error,
                candidates,
            })
        },
    )
}

/// Single authoritative S10 provider failover & probe-policy chip.
#[compile_chips(typed)]
pub fn s10_provider_failover<'a>(
) -> impl CompositeChip<ProviderRoutingContext, ProviderFailoverRequest<'a>, AdmittedProviderFailover> {
    StaticChain::bind_chips(
        "S10ProviderFailover",
        "provider_failover_request",
        "admitted_provider_failover",
        [
            Chip::new(
                "ValidateProviderFailoverScope",
                "provider_failover_request",
                "validated_provider_failover",
                Effect::Pure,
                validate_provider_failover_scope,
            ),
            Chip::new(
                "AdjudicateProviderFailoverPlan",
                "validated_provider_failover",
                "admitted_provider_failover",
                Effect::Pure,
                adjudicate_provider_failover_plan,
            ),
        ],
    )
}
