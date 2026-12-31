// @chip:circuit-pure
use ha_types::chip_chain::{Chain2, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 1. S10ProviderSelectChip: ValidateProviderSelectInput -> ResolveProviderEndpointPlan
// ---------------------------------------------------------------------------

/// Step 1 (`s10_provider_select`): validates mode-specific inputs, resolves `role_key`,
/// and normalizes request fields.
fn validate_provider_select_input<'a>(
    ctx: &ProviderRoutingContext,
    req: ProviderSelectRequest<'a>,
) -> Result<ValidatedProviderSelect, String> {
    let is_task_turn = cmp::eq(req.mode, ProviderSelectMode::TaskTurn);
    let is_intake = cmp::eq(req.mode, ProviderSelectMode::Intake);
    let is_default_pool = cmp::eq(req.mode, ProviderSelectMode::DefaultPoolOnly);

    let (role_key, is_subagent, snap_provider_id, snap_model_override) = mux::mux2_lazy(
        is_task_turn,
        (),
        |_| -> Result<(String, bool, Option<String>, Option<String>), String> {
            let rk = clean_opt(ctx.task_role_key.as_deref()).ok_or_else(|| {
                "task_role_key is required in ProviderRoutingContext for TaskTurn selection"
                    .to_string()
            })?;
            Ok((
                rk,
                req.is_subagent,
                clean_opt(req.provider_id),
                clean_opt(req.model_override),
            ))
        },
        |_| {
            mux::mux2_lazy(
                is_intake,
                (),
                |_| -> Result<(String, bool, Option<String>, Option<String>), String> {
                    let agent_key = clean_opt(req.agent_key)
                        .ok_or_else(|| "agentKey must not be empty for Intake selection".to_string())?;
                    let agent_role = ConsoleAgentRole::from_agent_key(&agent_key);
                    let role_rule = appsdk_table_engine::find_rule(
                        INTAKE_AGENT_ROLE_ROUTING_TABLE,
                        |r| r.0 == agent_role,
                    )
                    .map_err(str::to_string)?
                    .ok_or_else(|| "INTAKE_AGENT_ROLE_ROUTING_TABLE missing agent role".to_string())?;
                    Ok((
                        role_rule.1.to_string(),
                        false,
                        clean_opt(req.provider_id),
                        clean_opt(req.model_override),
                    ))
                },
                |_| {
                    mux::mux2_lazy(
                        is_default_pool,
                        (),
                        |_| Ok(("default".to_string(), false, None, None)),
                        |_| -> Result<(String, bool, Option<String>, Option<String>), String> {
                            let pid = clean_opt(req.provider_id)
                                .ok_or_else(|| "providerId must not be empty".to_string())?;
                            let rk = clean_opt(ctx.task_role_key.as_deref())
                                .or_else(|| clean_opt(req.agent_key))
                                .unwrap_or_else(|| "explicit".to_string());
                            Ok((rk, false, Some(pid), clean_opt(req.model_override)))
                        },
                    )
                },
            )
        },
    )?;

    let role_key = ValidatedProviderSelect::validate_role_key(&role_key)?;

    Ok(ValidatedProviderSelect::mint(
        ha_types::ontology::__mint_seal(),
        ha_types::ontology::ValidatedProviderSelectInput {
            mode: req.mode,
            role_key,
            is_subagent,
            snap_provider_id,
            snap_model_override,
            allow_default_fallback: req.allow_default_fallback,
            require_enabled: req.require_enabled,
            require_auth_and_circuit: req.require_auth_and_circuit,
        },
    ))
}

fn wire_protocol_for_transport(
    ctx: &ProviderRoutingContext,
    spec: &ProviderCandidateSpec,
    transport_mode: ProviderTransportMode,
) -> ProviderProtocol {
    let is_codex = cmp::eq(transport_mode, ProviderTransportMode::CodexOauth);
    let is_cli = logic::or(
        cmp::eq(transport_mode, ProviderTransportMode::AgyCli),
        cmp::eq(transport_mode, ProviderTransportMode::PiCli),
    );
    mux::mux2(
        is_codex,
        ProviderProtocol::CodexResponses,
        mux::mux2(
            is_cli,
            ProviderProtocol::Responses,
            resolve_wire_protocol(spec.protocol.as_deref(), ctx.default_protocol()),
        ),
    )
}

fn admit_routing_validation_for_pool_spec(
    ctx: &ProviderRoutingContext,
    validated: &ValidatedProviderSelect,
    spec: &ProviderCandidateSpec,
    chosen_model: Option<String>,
    transport_mode: ProviderTransportMode,
    routable: bool,
) -> Result<AdmittedProviderSelect, String> {
    let canon = canonical_provider_id(&spec.id);
    mux::mux2_lazy(
        spec.enabled,
        (),
        |_| Ok(()),
        |_| Err(format!("路由 Provider `{canon}` 已停用，请先启用后再设为路由目标。")),
    )?;
    let oauth_unauthorized = logic::and(
        cmp::eq(transport_mode, ProviderTransportMode::CodexOauth),
        logic::not(spec.oauth_authorized),
    );
    mux::mux2_lazy(
        logic::not(oauth_unauthorized),
        (),
        |_| Ok(()),
        |_| {
            Err(format!(
                "路由 Provider `{canon}` (Codex OAuth / ChatGPT) 尚未完成认证，禁止生效；请先完成 OAuth 授权或改用其他可用 Provider。"
            ))
        },
    )?;
    let unhealthy = logic::or(
        cmp::gt(spec.consecutive_failures, 0),
        spec.circuit_open,
    );
    let detail = spec
        .last_error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("最近探针或调用失败");
    let health_warning = mux::mux2_owned(
        unhealthy,
        Some(format!(
            "Provider `{canon}` 当前健康检查存在异常（{detail}），已保存但建议检查或配置可用备用节点。"
        )),
        None,
    );
    let wire_protocol = wire_protocol_for_transport(ctx, spec, transport_mode);
    Ok(AdmittedProviderSelect::mint(
        ha_types::ontology::__mint_seal(),
        ha_types::ontology::AdmittedProviderSelectInput {
            mode: validated.mode(),
            role_key: validated.role_key().to_string(),
            source: ProviderSelectionSource::PoolEntry,
            selected_provider_id: spec.id.clone(),
            transport_mode,
            wire_protocol,
            selected_model: chosen_model.or_else(|| spec.model.clone()),
            effective_effort: None,
            resolved_base_url: spec.base_url.clone(),
            requires_oauth_token: cmp::eq(transport_mode, ProviderTransportMode::CodexOauth),
            auth_and_probe_routable: routable,
            static_config_lookup_id: None,
            fallback_kind_for_default: None,
            health_warning,
        },
    ))
}

fn build_admitted_for_pool_spec(
    ctx: &ProviderRoutingContext,
    validated: &ValidatedProviderSelect,
    spec: &ProviderCandidateSpec,
    chosen_model: Option<String>,
    role_cfg: Option<&SubagentDefaultConfig>,
) -> Result<AdmittedProviderSelect, String> {
    let provider_mode = ctx.effective_provider_mode();
    let transport_mode = resolve_provider_transport_mode(&spec.kind);
    let routable = is_candidate_auth_and_probe_routable(spec, provider_mode);
    let is_routing_validation = cmp::eq(validated.mode(), ProviderSelectMode::RoutingValidation);
    let routing_chosen_model = chosen_model.clone();

    mux::mux2_lazy(
        is_routing_validation,
        (),
        |_| {
            admit_routing_validation_for_pool_spec(
                ctx,
                validated,
                spec,
                routing_chosen_model,
                transport_mode,
                routable,
            )
        },
        |_| {
            let enabled_ok = logic::implies(validated.require_enabled(), spec.enabled);
            mux::mux2_lazy(
                enabled_ok,
                (),
                |_| Ok(()),
                |_| {
                    Err(format!(
                        "Provider '{}' 已被停用，请在系统设置中启用或切换默认 Provider。",
                        spec.id
                    ))
                },
            )?;
            let routable_ok = logic::implies(validated.require_auth_and_circuit(), routable);
            mux::mux2_lazy(
                routable_ok,
                (),
                |_| Ok(()),
                |_| {
                    Err(format!(
                        "Provider '{}' 当前不可路由（已停用、未完成认证或熔断打开）。",
                        spec.id
                    ))
                },
            )?;

            let entry = to_pool_entry(spec);
            let fallback_role_cfg = lookup_role_thinking_effort_policy(validated.role_key())
                .and_then(|p| p.fallback_role_key)
                .and_then(|fk| {
                    let defaults_map = to_subagent_defaults_map(&ctx.role_defaults);
                    resolve_role_default_config(fk, &defaults_map).cloned()
                });
            let effective_effort = resolve_effective_thinking_effort_with_fallback(
                validated.role_key(),
                role_cfg,
                fallback_role_cfg.as_ref(),
                &entry,
            );
            let primary_model = chosen_model
                .or_else(|| clean_opt(spec.model.as_deref()))
                .or_else(|| spec.models.first().cloned());

            mux::mux2_lazy(
                cmp::eq(transport_mode, ProviderTransportMode::CodexOauth),
                (),
                |_| -> Result<AdmittedProviderSelect, String> {
                    let model = primary_model.clone().ok_or_else(|| {
                        format!(
                            "Codex OAuth provider '{}' 未配置默认模型（model / models 为空），拒绝回退到硬编码模型。",
                            spec.id
                        )
                    })?;
                    let base_url = clean_opt(spec.base_url.as_deref())
                        .unwrap_or_else(|| CODEX_DEFAULT_BASE_URL.into());
                    Ok(AdmittedProviderSelect::mint(
                        ha_types::ontology::__mint_seal(),
                        ha_types::ontology::AdmittedProviderSelectInput {
                            mode: validated.mode(),
                            role_key: validated.role_key().to_string(),
                            source: ProviderSelectionSource::PoolEntry,
                            selected_provider_id: spec.id.clone(),
                            transport_mode,
                            wire_protocol: ProviderProtocol::CodexResponses,
                            selected_model: Some(model),
                            effective_effort: effective_effort.clone(),
                            resolved_base_url: Some(base_url),
                            requires_oauth_token: true,
                            auth_and_probe_routable: routable,
                            static_config_lookup_id: None,
                            fallback_kind_for_default: None,
                            health_warning: None,
                        },
                    ))
                },
                |_| {
                    mux::mux2_lazy(
                        cmp::eq(transport_mode, ProviderTransportMode::AgyCli),
                        (),
                        |_| -> Result<AdmittedProviderSelect, String> {
                            let model = primary_model.clone().ok_or_else(|| {
                                format!(
                                    "AGY provider '{}' 未配置模型，请先拉取 `agy models` 并选择模型",
                                    spec.id
                                )
                            })?;
                            let pm = clean_opt(spec.prompt_mode.as_deref())
                                .unwrap_or_else(|| "humanagent".into());
                            let agy_eff = effective_effort
                                .as_deref()
                                .and_then(map_agy_thinking_effort);
                            let suffix = agy_eff
                                .as_ref()
                                .map(|eff| format!("?effort={eff}"))
                                .unwrap_or_default();
                            let base_url = format!("agy://{pm}{suffix}");
                            Ok(AdmittedProviderSelect::mint(
                                ha_types::ontology::__mint_seal(),
                                ha_types::ontology::AdmittedProviderSelectInput {
                                    mode: validated.mode(),
                                    role_key: validated.role_key().to_string(),
                                    source: ProviderSelectionSource::PoolEntry,
                                    selected_provider_id: spec.id.clone(),
                                    transport_mode,
                                    wire_protocol: ProviderProtocol::Responses,
                                    selected_model: Some(model),
                                    effective_effort: agy_eff.map(ToString::to_string),
                                    resolved_base_url: Some(base_url),
                                    requires_oauth_token: false,
                                    auth_and_probe_routable: routable,
                                    static_config_lookup_id: None,
                                    fallback_kind_for_default: None,
                                    health_warning: None,
                                },
                            ))
                        },
                        |_| {
                            mux::mux2_lazy(
                                cmp::eq(transport_mode, ProviderTransportMode::PiCli),
                                (),
                                |_| -> Result<AdmittedProviderSelect, String> {
                                    let model = primary_model.clone().ok_or_else(|| {
                                        format!(
                                            "Pi provider '{}' 未配置模型，请先拉取 `pi --list-models` 并选择模型",
                                            spec.id
                                        )
                                    })?;
                                    let pm = clean_opt(spec.prompt_mode.as_deref())
                                        .unwrap_or_else(|| "humanagent".into());
                                    let pi_eff = effective_effort
                                        .as_deref()
                                        .and_then(crate::pi_cli_op::map_pi_thinking_effort);
                                    let suffix = pi_eff
                                        .as_ref()
                                        .map(|eff| format!("?effort={eff}"))
                                        .unwrap_or_default();
                                    let base_url = format!("pi://{pm}{suffix}");
                                    Ok(AdmittedProviderSelect::mint(
                                        ha_types::ontology::__mint_seal(),
                                        ha_types::ontology::AdmittedProviderSelectInput {
                                            mode: validated.mode(),
                                            role_key: validated.role_key().to_string(),
                                            source: ProviderSelectionSource::PoolEntry,
                                            selected_provider_id: spec.id.clone(),
                                            transport_mode,
                                            wire_protocol: ProviderProtocol::Responses,
                                            selected_model: Some(model),
                                            effective_effort: pi_eff.map(ToString::to_string),
                                            resolved_base_url: Some(base_url),
                                            requires_oauth_token: false,
                                            auth_and_probe_routable: routable,
                                            static_config_lookup_id: None,
                                            fallback_kind_for_default: None,
                                            health_warning: None,
                                        },
                                    ))
                                },
                                |_| -> Result<AdmittedProviderSelect, String> {
                                    let wire_protocol =
                                        wire_protocol_for_transport(ctx, spec, transport_mode);
                                    let base_url = clean_opt(spec.base_url.as_deref())
                                        .unwrap_or_else(|| ctx.default_base_url().to_string());
                                    let invalid_base_url = logic::and(
                                        cmp::eq(base_url.trim(), ""),
                                        cmp::ne(provider_mode, "fake"),
                                    );
                                    mux::mux2_lazy(
                                        logic::not(invalid_base_url),
                                        (),
                                        |_| Ok(()),
                                        |_| {
                                            Err(format!(
                                                "Provider '{}' 未配置有效 baseUrl，请在系统设置中填写地址并通过 Probe 检测。",
                                                spec.id
                                            ))
                                        },
                                    )?;
                                    let model = primary_model
                                        .clone()
                                        .unwrap_or_else(|| ctx.default_model().to_string());
                                    Ok(AdmittedProviderSelect::mint(
                                        ha_types::ontology::__mint_seal(),
                                        ha_types::ontology::AdmittedProviderSelectInput {
                                            mode: validated.mode(),
                                            role_key: validated.role_key().to_string(),
                                            source: ProviderSelectionSource::PoolEntry,
                                            selected_provider_id: spec.id.clone(),
                                            transport_mode,
                                            wire_protocol,
                                            selected_model: Some(model),
                                            effective_effort: effective_effort.clone(),
                                            resolved_base_url: Some(base_url),
                                            requires_oauth_token: false,
                                            auth_and_probe_routable: routable,
                                            static_config_lookup_id: None,
                                            fallback_kind_for_default: None,
                                            health_warning: None,
                                        },
                                    ))
                                },
                            )
                        },
                    )
                },
            )
        },
    )
}

fn select_default_pool_spec<'a>(
    ctx: &'a ProviderRoutingContext,
    _validated: &ValidatedProviderSelect,
) -> Result<Option<&'a ProviderCandidateSpec>, String> {
    let configured_default = ctx.clean_default_provider_id()
        .map(canonical_provider_id);
    let facts: Vec<DefaultProviderCandidateFact> = ctx
        .pool
        .iter()
        .map(|spec| DefaultProviderCandidateFact {
            provider_id: spec.id.clone(),
            kind: spec.kind.clone(),
            is_configured_default: configured_default == Some(spec.id.as_str())
                || configured_default == Some(canonical_provider_id(&spec.id)),
            routable: is_candidate_auth_and_probe_routable(spec, ctx.effective_provider_mode()),
        })
        .collect();
    let selected_id = select_default_provider(&facts).map_err(str::to_string)?;
    Ok(selected_id.and_then(|id| ctx.pool.iter().find(|spec| spec.id == id)))
}

fn admit_default_endpoint_fallback(
    ctx: &ProviderRoutingContext,
    validated: &ValidatedProviderSelect,
    selected_provider_id: String,
    static_config_lookup_id: Option<String>,
) -> AdmittedProviderSelect {
    let (fallback_pid, fallback_kind) =
        fallback_provider_meta_for_protocol(ctx.default_protocol());
    let pid = mux::mux2_owned(
        cmp::eq(selected_provider_id.trim(), ""),
        fallback_pid.to_string(),
        selected_provider_id,
    );
    let source = mux::mux2(
        cmp::is_some(&static_config_lookup_id),
        ProviderSelectionSource::StaticConfigProvider,
        ProviderSelectionSource::DefaultEndpointFallback,
    );
    AdmittedProviderSelect::mint(
        ha_types::ontology::__mint_seal(),
        ha_types::ontology::AdmittedProviderSelectInput {
            mode: validated.mode(),
            role_key: validated.role_key().to_string(),
            source,
            selected_provider_id: pid,
            transport_mode: resolve_provider_transport_mode(fallback_kind),
            wire_protocol: ctx.default_protocol(),
            selected_model: Some(ctx.default_model().to_string()),
            effective_effort: ctx.default_reasoning_effort(),
            resolved_base_url: Some(ctx.default_base_url().to_string()),
            requires_oauth_token: false,
            auth_and_probe_routable: true,
            static_config_lookup_id,
            fallback_kind_for_default: Some(fallback_kind),
            health_warning: None,
        },
    )
}

fn resolve_default_pool_only(
    ctx: &ProviderRoutingContext,
    validated: &ValidatedProviderSelect,
    role_cfg: Option<&SubagentDefaultConfig>,
) -> Result<AdmittedProviderSelect, String> {
    let spec = select_default_pool_spec(ctx, validated)?
        .ok_or_else(|| "no routable default provider in pool".to_string())?;
    let model = clean_opt(spec.model.as_deref())
        .or_else(|| spec.models.first().cloned());
    build_admitted_for_pool_spec(ctx, validated, spec, model, role_cfg)
}

fn resolve_explicit_candidate(
    ctx: &ProviderRoutingContext,
    validated: &ValidatedProviderSelect,
    role_cfg: Option<&SubagentDefaultConfig>,
    role_provider: Option<&str>,
    role_model: Option<&str>,
) -> Result<AdmittedProviderSelect, String> {
    let pid = validated
        .snap_provider_id()
        .ok_or_else(|| "explicit providerId is required".to_string())?;
    let canon = canonical_provider_id(pid);
    let missing_err = mux::mux2_owned(
        cmp::eq(validated.mode(), ProviderSelectMode::RoutingValidation),
        format!("路由 Provider `{canon}` 不在当前节点的 Provider Pool 中，无法生效。"),
        format!("provider `{canon}` not found in provider pool"),
    );
    let spec = lookup_pool_spec(&ctx.pool, pid).ok_or(missing_err)?;
    let entry = to_pool_entry(spec);
    let chosen_model = resolve_model_for_provider_entry(
        &entry,
        validated.snap_model_override(),
        role_model,
        role_provider,
        ctx.clean_default_provider_id(),
        ctx.clean_default_model_id(),
        Some(pid),
    );
    build_admitted_for_pool_spec(ctx, validated, spec, chosen_model, role_cfg)
}

fn resolve_intake(
    ctx: &ProviderRoutingContext,
    validated: &ValidatedProviderSelect,
    role_cfg: Option<&SubagentDefaultConfig>,
    role_provider: Option<&str>,
    role_model: Option<&str>,
) -> Result<AdmittedProviderSelect, String> {
    let priority_rule = appsdk_table_engine::find_rule(PROVIDER_SELECT_PRIORITY_TABLE, |r| {
        r.mode == ProviderSelectMode::Intake
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "PROVIDER_SELECT_PRIORITY_TABLE missing Intake rule".to_string())?;

    let effective_pid = mux::mux2(
        cmp::eq(priority_rule.source, ProviderPrimarySource::TaskFirstThenRole),
        validated.snap_provider_id().or(role_provider),
        role_provider,
    )
    .or(ctx.clean_default_provider_id());
    let candidate_with_model = effective_pid
        .and_then(|pid| lookup_pool_spec(&ctx.pool, pid))
        .map(|spec| {
            let entry = to_pool_entry(spec);
            let chosen = resolve_model_for_provider_entry(
                &entry,
                validated.snap_model_override(),
                role_model,
                role_provider,
                ctx.clean_default_provider_id(),
                ctx.clean_default_model_id(),
                validated.snap_provider_id(),
            );
            (spec, chosen)
        })
        .or_else(|| {
            select_default_pool_spec(ctx, validated).ok().flatten().map(|spec| {
                let chosen = clean_opt(spec.model.as_deref())
                    .or_else(|| spec.models.first().cloned());
                (spec, chosen)
            })
        });

    let admitted_from_pool = candidate_with_model
        .map(|(spec, chosen_model)| -> Result<Option<AdmittedProviderSelect>, String> {
            let spec_transport = resolve_provider_transport_mode(&spec.kind);
            let admission =
                build_admitted_for_pool_spec(ctx, validated, spec, chosen_model, role_cfg);
            let oauth_fallback = logic::and(
                cmp::eq(spec_transport, ProviderTransportMode::CodexOauth),
                validated.allow_default_fallback(),
            );
            let admission_is_ok = admission.is_ok();
            mux::mux2_lazy(
                admission_is_ok,
                admission,
                |res| {
                    res.map(|admitted| {
                        let unauthenticated_oauth_fallback = logic::and3(
                            cmp::eq(admitted.transport_mode(), ProviderTransportMode::CodexOauth),
                            logic::not(spec.oauth_authorized),
                            validated.allow_default_fallback(),
                        );
                        mux::mux2_owned(
                            unauthenticated_oauth_fallback,
                            None,
                            Some(admitted),
                        )
                    })
                },
                |res| res.map(Some).or_else(|err| mux::mux2_owned(oauth_fallback, Ok(None), Err(err))),
            )
        })
        .transpose()?
        .flatten();

    mux::mux2_lazy(
        cmp::is_some(&admitted_from_pool),
        admitted_from_pool,
        |admitted| Ok(admitted.expect("checked some")),
        |_| {
            let can_fallback = logic::or(
                cmp::eq(ctx.effective_provider_mode(), "fake"),
                logic::not(cmp::eq(ctx.default_base_url().trim(), "")),
            );
            mux::mux2_lazy(
                can_fallback,
                (),
                |_| {
                    let fallback_pid = ctx
                        .clean_default_provider_id()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "default".to_string());
                    Ok(admit_default_endpoint_fallback(
                        ctx,
                        validated,
                        fallback_pid,
                        None,
                    ))
                },
                |_| Err("未配置全局默认 Provider，请在系统设置中配置全局默认 Provider。".to_string()),
            )
        },
    )
}

fn resolve_task_turn(
    ctx: &ProviderRoutingContext,
    validated: &ValidatedProviderSelect,
    role_cfg: Option<&SubagentDefaultConfig>,
    role_provider: Option<&str>,
    role_model: Option<&str>,
) -> Result<AdmittedProviderSelect, String> {
    let priority_rule = appsdk_table_engine::find_rule(PROVIDER_SELECT_PRIORITY_TABLE, |r| {
        r.mode == ProviderSelectMode::TaskTurn
            && r.is_subagent == Some(validated.is_subagent())
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "PROVIDER_SELECT_PRIORITY_TABLE missing TaskTurn rule".to_string())?;

    let task_first = validated.snap_provider_id().or(role_provider);
    let effective_pid = mux::mux2(
        cmp::eq(priority_rule.source, ProviderPrimarySource::TaskFirstThenRole),
        task_first,
        role_provider,
    )
    .or(ctx.clean_default_provider_id());

    let admitted_from_pool = effective_pid
        .and_then(|pid| lookup_pool_spec(&ctx.pool, pid))
        .map(|spec| {
            let entry = to_pool_entry(spec);
            let chosen_model = resolve_model_for_provider_entry(
                &entry,
                validated.snap_model_override(),
                role_model,
                role_provider,
                ctx.clean_default_provider_id(),
                ctx.clean_default_model_id(),
                validated.snap_provider_id(),
            );
            build_admitted_for_pool_spec(ctx, validated, spec, chosen_model, role_cfg)
        })
        .transpose()?;

    mux::mux2_lazy(
        cmp::is_some(&admitted_from_pool),
        admitted_from_pool,
        |admitted| Ok(admitted.expect("checked some")),
        |_| {
            let missing_default = logic::and(
                cmp::ne(ctx.effective_provider_mode(), "fake"),
                cmp::eq(ctx.default_base_url().trim(), ""),
            );
            mux::mux2_lazy(
                missing_default,
                (),
                |_| Err("未配置全局默认 Provider，请在系统设置中配置全局默认 Provider。".to_string()),
                |_| {
                    let static_lookup = validated.snap_provider_id().and_then(|pid| {
                        let canon = canonical_provider_id(pid);
                        ctx.static_provider_ids
                            .iter()
                            .find(|id| id.as_str() == pid || id.as_str() == canon)
                            .cloned()
                    });
                    let (fallback_pid, _) =
                        fallback_provider_meta_for_protocol(ctx.default_protocol());
                    let selected_pid = effective_pid
                        .map(canonical_provider_id)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| fallback_pid.to_string());
                    Ok(admit_default_endpoint_fallback(
                        ctx,
                        validated,
                        selected_pid,
                        static_lookup,
                    ))
                },
            )
        },
    )
}

/// Step 2 (`s10_provider_select`): adjudicates provider/model/protocol/effort selection
/// across `PROVIDER_SELECT_PRIORITY_TABLE`, `DEFAULT_PROVIDER_SELECTION_TABLE`,
/// `resolve_model_for_provider_entry`, `resolve_effective_thinking_effort`,
/// `PROVIDER_TRANSPORT_TABLE`, and `PROVIDER_PROTOCOL_WIRE_TABLE`.
fn resolve_provider_endpoint_plan(
    ctx: &ProviderRoutingContext,
    validated: ValidatedProviderSelect,
) -> Result<AdmittedProviderSelect, String> {
    let defaults_map = to_subagent_defaults_map(&ctx.role_defaults);
    let role_cfg = resolve_role_default_config(validated.role_key(), &defaults_map).cloned();
    let role_provider = clean_opt(role_cfg.as_ref().and_then(|c| c.provider.as_deref()));
    let role_model = clean_opt(role_cfg.as_ref().and_then(|c| c.model.as_deref()));
    let role_cfg_ref = role_cfg.as_ref();

    let is_default_pool = cmp::eq(validated.mode(), ProviderSelectMode::DefaultPoolOnly);
    let is_explicit = logic::or(
        cmp::eq(validated.mode(), ProviderSelectMode::ExplicitCandidate),
        cmp::eq(validated.mode(), ProviderSelectMode::RoutingValidation),
    );
    let is_intake = cmp::eq(validated.mode(), ProviderSelectMode::Intake);
    let args = (
        ctx,
        &validated,
        role_cfg_ref,
        role_provider.as_deref(),
        role_model.as_deref(),
    );

    mux::mux2_lazy(
        is_default_pool,
        &args,
        |(ctx, validated, role_cfg, _role_provider, _role_model)| {
            resolve_default_pool_only(ctx, validated, *role_cfg)
        },
        |a| {
            mux::mux2_lazy(
                is_explicit,
                a,
                |(ctx, validated, role_cfg, role_provider, role_model)| {
                    resolve_explicit_candidate(ctx, validated, *role_cfg, *role_provider, *role_model)
                },
                |a| {
                    mux::mux2_lazy(
                        is_intake,
                        a,
                        |(ctx, validated, role_cfg, role_provider, role_model)| {
                            resolve_intake(ctx, validated, *role_cfg, *role_provider, *role_model)
                        },
                        |(ctx, validated, role_cfg, role_provider, role_model)| {
                            resolve_task_turn(
                                ctx,
                                validated,
                                *role_cfg,
                                *role_provider,
                                *role_model,
                            )
                        },
                    )
                },
            )
        },
    )
}

pub const CHIP_CHAIN_S10_PROVIDER_SELECT: ChipChainSpec<2> = ChipChainSpec::new(
    "S10ProviderSelect",
    "provider_select_request",
    "admitted_provider_select",
    [
        ChipStepSpec::new("ValidateProviderSelectInput", "provider_select_request", "validated_provider_select", Effect::Pure),
        ChipStepSpec::new("ResolveProviderEndpointPlan", "validated_provider_select", "admitted_provider_select", Effect::Pure),
    ],
);

/// Single authoritative S10 provider/model/protocol selection chip.

pub fn s10_provider_select<'a>(
) -> impl CompositeChip<ProviderRoutingContext, ProviderSelectRequest<'a>, AdmittedProviderSelect> {
    Chain2::new(
        &CHIP_CHAIN_S10_PROVIDER_SELECT,
        validate_provider_select_input,
        resolve_provider_endpoint_plan,
    )
}