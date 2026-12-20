use super::*;

// ---------------------------------------------------------------------------
// 1. S10ProviderSelectChip: ValidateProviderSelectInput -> ResolveProviderEndpointPlan
// ---------------------------------------------------------------------------

/// Step 1 (`s10_provider_select`): validates mode-specific inputs, resolves `role_key`,
/// and normalizes request fields.
fn validate_provider_select_input<'a>(
    ctx: &ProviderRoutingContext,
    req: ProviderSelectRequest<'a>,
) -> Result<ValidatedProviderSelect, String> {
    let (role_key, is_subagent, snap_provider_id, snap_model_override) = match req.mode {
        ProviderSelectMode::TaskTurn => {
            let rk = clean_opt(ctx.task_role_key.as_deref()).ok_or_else(|| {
                "task_role_key is required in ProviderRoutingContext for TaskTurn selection"
                    .to_string()
            })?;
            (
                rk,
                req.is_subagent,
                clean_opt(req.provider_id),
                clean_opt(req.model_override),
            )
        }
        ProviderSelectMode::Intake => {
            let agent_key = clean_opt(req.agent_key)
                .ok_or_else(|| "agentKey must not be empty for Intake selection".to_string())?;
            let rk = if ConsoleAgentRole::from_agent_key(&agent_key) == ConsoleAgentRole::Ceo {
                "ceo"
            } else {
                "explicit"
            };
            (rk.to_string(), false, None, None)
        }
        ProviderSelectMode::DefaultPoolOnly => ("default".to_string(), false, None, None),
        ProviderSelectMode::ExplicitCandidate | ProviderSelectMode::RoutingValidation => {
            let pid = clean_opt(req.provider_id)
                .ok_or_else(|| "providerId must not be empty".to_string())?;
            let rk = clean_opt(ctx.task_role_key.as_deref())
                .or_else(|| clean_opt(req.agent_key))
                .unwrap_or_else(|| "explicit".to_string());
            (
                rk,
                false,
                Some(pid),
                clean_opt(req.model_override),
            )
        }
    };

    let role_key = ValidatedProviderSelect::validate_role_key(&role_key)?;

    Ok(ValidatedProviderSelect {
        mode: req.mode,
        role_key,
        is_subagent,
        snap_provider_id,
        snap_model_override,
        allow_default_fallback: req.allow_default_fallback,
        require_enabled: req.require_enabled,
        require_auth_and_circuit: req.require_auth_and_circuit,
    })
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

    if validated.mode == ProviderSelectMode::RoutingValidation {
        let canon = canonical_provider_id(&spec.id);
        if !spec.enabled {
            return Err(format!(
                "路由 Provider `{canon}` 已停用，请先启用后再设为路由目标。"
            ));
        }
        if transport_mode == ProviderTransportMode::CodexOauth && !spec.oauth_authorized {
            return Err(format!(
                "路由 Provider `{canon}` (Codex OAuth / ChatGPT) 尚未完成认证，禁止生效；请先完成 OAuth 授权或改用其他可用 Provider。"
            ));
        }
        let health_warning = if spec.consecutive_failures > 0 || spec.circuit_open {
            let detail = spec
                .last_error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("最近探针或调用失败");
            Some(format!(
                "Provider `{canon}` 当前健康检查存在异常（{detail}），已保存但建议检查或配置可用备用节点。"
            ))
        } else {
            None
        };
        let wire_protocol = match transport_mode {
            ProviderTransportMode::CodexOauth => ProviderProtocol::CodexResponses,
            ProviderTransportMode::AgyCli | ProviderTransportMode::PiCli => {
                ProviderProtocol::Responses
            }
            ProviderTransportMode::HttpEndpoint => resolve_wire_protocol(
                spec.protocol.as_deref(),
                ctx.default_protocol(),
            ),
        };
        return Ok(AdmittedProviderSelect {
            mode: validated.mode,
            role_key: validated.role_key.clone(),
            source: ProviderSelectionSource::PoolEntry,
            selected_provider_id: spec.id.clone(),
            transport_mode,
            wire_protocol,
            selected_model: chosen_model.or_else(|| spec.model.clone()),
            effective_effort: None,
            resolved_base_url: spec.base_url.clone(),
            requires_oauth_token: transport_mode == ProviderTransportMode::CodexOauth,
            auth_and_probe_routable: routable,
            static_config_lookup_id: None,
            fallback_kind_for_default: None,
            health_warning,
        });
    }

    if validated.require_enabled && !spec.enabled {
        return Err(format!(
            "Provider '{}' 已被停用，请在系统设置中启用或切换默认 Provider。",
            spec.id
        ));
    }
    if validated.require_auth_and_circuit && !routable {
        return Err(format!(
            "Provider '{}' 当前不可路由（已停用、未完成认证或熔断打开）。",
            spec.id
        ));
    }

    let entry = to_pool_entry(spec);
    let effective_effort =
        resolve_effective_thinking_effort(&validated.role_key, role_cfg, &entry);
    let primary_model = chosen_model
        .or_else(|| clean_opt(spec.model.as_deref()))
        .or_else(|| spec.models.first().cloned());

    match transport_mode {
        ProviderTransportMode::CodexOauth => {
            let model = primary_model.ok_or_else(|| {
                format!(
                    "Codex OAuth provider '{}' 未配置默认模型（model / models 为空），拒绝回退到硬编码模型。",
                    spec.id
                )
            })?;
            let base_url =
                clean_opt(spec.base_url.as_deref()).unwrap_or_else(|| CODEX_DEFAULT_BASE_URL.into());
            Ok(AdmittedProviderSelect {
                mode: validated.mode,
                role_key: validated.role_key.clone(),
                source: ProviderSelectionSource::PoolEntry,
                selected_provider_id: spec.id.clone(),
                transport_mode,
                wire_protocol: ProviderProtocol::CodexResponses,
                selected_model: Some(model),
                effective_effort,
                resolved_base_url: Some(base_url),
                requires_oauth_token: true,
                auth_and_probe_routable: routable,
                static_config_lookup_id: None,
                fallback_kind_for_default: None,
                health_warning: None,
            })
        }
        ProviderTransportMode::AgyCli => {
            let model = primary_model.ok_or_else(|| {
                format!(
                    "AGY provider '{}' 未配置模型，请先拉取 `agy models` 并选择模型",
                    spec.id
                )
            })?;
            let pm = clean_opt(spec.prompt_mode.as_deref()).unwrap_or_else(|| "humanagent".into());
            let agy_eff = effective_effort
                .as_deref()
                .and_then(map_agy_thinking_effort);
            let base_url = match agy_eff {
                Some(eff) => format!("agy://{pm}?effort={eff}"),
                None => format!("agy://{pm}"),
            };
            Ok(AdmittedProviderSelect {
                mode: validated.mode,
                role_key: validated.role_key.clone(),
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
            })
        }
        ProviderTransportMode::PiCli => {
            let model = primary_model.ok_or_else(|| {
                format!(
                    "Pi provider '{}' 未配置模型，请先拉取 `pi --list-models` 并选择模型",
                    spec.id
                )
            })?;
            let pm = clean_opt(spec.prompt_mode.as_deref()).unwrap_or_else(|| "humanagent".into());
            let pi_eff = effective_effort
                .as_deref()
                .and_then(crate::pi_cli_op::map_pi_thinking_effort);
            let base_url = match pi_eff {
                Some(eff) => format!("pi://{pm}?effort={eff}"),
                None => format!("pi://{pm}"),
            };
            Ok(AdmittedProviderSelect {
                mode: validated.mode,
                role_key: validated.role_key.clone(),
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
            })
        }
        ProviderTransportMode::HttpEndpoint => {
            let wire_protocol = resolve_wire_protocol(
                spec.protocol.as_deref(),
                ctx.default_protocol(),
            );
            let base_url = clean_opt(spec.base_url.as_deref())
                .unwrap_or_else(|| ctx.default_base_url().to_string());
            if base_url.trim().is_empty() && provider_mode != "fake" {
                return Err(format!(
                    "Provider '{}' 未配置有效 baseUrl，请在系统设置中填写地址并通过 Probe 检测。",
                    spec.id
                ));
            }
            let model = primary_model.unwrap_or_else(|| ctx.default_model().to_string());
            Ok(AdmittedProviderSelect {
                mode: validated.mode,
                role_key: validated.role_key.clone(),
                source: ProviderSelectionSource::PoolEntry,
                selected_provider_id: spec.id.clone(),
                transport_mode,
                wire_protocol,
                selected_model: Some(model),
                effective_effort,
                resolved_base_url: Some(base_url),
                requires_oauth_token: false,
                auth_and_probe_routable: routable,
                static_config_lookup_id: None,
                fallback_kind_for_default: None,
                health_warning: None,
            })
        }
    }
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
    let pid = if selected_provider_id.trim().is_empty() {
        fallback_pid.to_string()
    } else {
        selected_provider_id
    };
    let source = if static_config_lookup_id.is_some() {
        ProviderSelectionSource::StaticConfigProvider
    } else {
        ProviderSelectionSource::DefaultEndpointFallback
    };
    AdmittedProviderSelect {
        mode: validated.mode,
        role_key: validated.role_key.clone(),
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
    }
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
    let role_cfg = resolve_role_default_config(&validated.role_key, &defaults_map).cloned();
    let role_provider = clean_opt(role_cfg.as_ref().and_then(|c| c.provider.as_deref()));
    let role_model = clean_opt(role_cfg.as_ref().and_then(|c| c.model.as_deref()));

    match validated.mode {
        ProviderSelectMode::DefaultPoolOnly => {
            let spec = select_default_pool_spec(ctx, &validated)?
                .ok_or_else(|| "no routable default provider in pool".to_string())?;
            let model = clean_opt(spec.model.as_deref())
                .or_else(|| spec.models.first().cloned());
            build_admitted_for_pool_spec(ctx, &validated, spec, model, role_cfg.as_ref())
        }
        ProviderSelectMode::ExplicitCandidate | ProviderSelectMode::RoutingValidation => {
            let pid = validated
                .snap_provider_id
                .as_deref()
                .ok_or_else(|| "explicit providerId is required".to_string())?;
            let canon = canonical_provider_id(pid);
            let spec = lookup_pool_spec(&ctx.pool, pid).ok_or_else(|| {
                if validated.mode == ProviderSelectMode::RoutingValidation {
                    format!("路由 Provider `{canon}` 不在当前节点的 Provider Pool 中，无法生效。")
                } else {
                    format!("provider `{canon}` not found in provider pool")
                }
            })?;
            let entry = to_pool_entry(spec);
            let chosen_model = resolve_model_for_provider_entry(
                &entry,
                validated.snap_model_override.as_deref(),
                role_model.as_deref(),
                role_provider.as_deref(),
                ctx.clean_default_provider_id(),
                ctx.clean_default_model_id(),
                Some(pid),
            );
            build_admitted_for_pool_spec(ctx, &validated, spec, chosen_model, role_cfg.as_ref())
        }
        ProviderSelectMode::Intake => {
            let priority_rule = appsdk_table_engine::find_rule(PROVIDER_SELECT_PRIORITY_TABLE, |r| {
                r.mode == ProviderSelectMode::Intake
            })
            .map_err(str::to_string)?
            .ok_or_else(|| "PROVIDER_SELECT_PRIORITY_TABLE missing Intake rule".to_string())?;
            let _ = priority_rule;

            let effective_pid = role_provider
                .as_deref()
                .or(ctx.clean_default_provider_id());
            let candidate_with_model = effective_pid
                .and_then(|pid| lookup_pool_spec(&ctx.pool, pid))
                .map(|spec| {
                    let entry = to_pool_entry(spec);
                    let chosen = resolve_model_for_provider_entry(
                        &entry,
                        None,
                        role_model.as_deref(),
                        role_provider.as_deref(),
                        ctx.clean_default_provider_id(),
                        ctx.clean_default_model_id(),
                        None,
                    );
                    (spec, chosen)
                })
                .or_else(|| {
                    select_default_pool_spec(ctx, &validated).ok().flatten().map(|spec| {
                        let chosen = clean_opt(spec.model.as_deref())
                            .or_else(|| spec.models.first().cloned());
                        (spec, chosen)
                    })
                });

            if let Some((spec, chosen_model)) = candidate_with_model {
                match build_admitted_for_pool_spec(
                    ctx,
                    &validated,
                    spec,
                    chosen_model,
                    role_cfg.as_ref(),
                ) {
                    Ok(admitted) => {
                        if admitted.transport_mode == ProviderTransportMode::CodexOauth
                            && !spec.oauth_authorized
                            && validated.allow_default_fallback
                        {
                            // Unauthenticated OAuth in Intake falls through to default_endpoint check.
                        } else {
                            return Ok(admitted);
                        }
                    }
                    Err(err)
                        if resolve_provider_transport_mode(&spec.kind)
                            == ProviderTransportMode::CodexOauth
                            && validated.allow_default_fallback =>
                    {
                        let _ = err;
                    }
                    Err(err) => return Err(err),
                }
            }

            if ctx.effective_provider_mode() == "fake"
                || !ctx.default_base_url().trim().is_empty()
            {
                let fallback_pid = ctx.clean_default_provider_id().map(ToString::to_string)
                    .unwrap_or_else(|| "default".to_string());
                return Ok(admit_default_endpoint_fallback(
                    ctx,
                    &validated,
                    fallback_pid,
                    None,
                ));
            }

            Err("未配置全局默认 Provider，请在系统设置中配置全局默认 Provider。".to_string())
        }
        ProviderSelectMode::TaskTurn => {
            let priority_rule = appsdk_table_engine::find_rule(PROVIDER_SELECT_PRIORITY_TABLE, |r| {
                r.mode == ProviderSelectMode::TaskTurn
                    && r.is_subagent == Some(validated.is_subagent)
            })
            .map_err(str::to_string)?
            .ok_or_else(|| "PROVIDER_SELECT_PRIORITY_TABLE missing TaskTurn rule".to_string())?;

            let effective_pid = match priority_rule.source {
                ProviderPrimarySource::RoleFirstThenTask => role_provider
                    .as_deref()
                    .or(validated.snap_provider_id.as_deref()),
                ProviderPrimarySource::TaskFirstThenRole => validated
                    .snap_provider_id
                    .as_deref()
                    .or(role_provider.as_deref()),
                ProviderPrimarySource::RoleOnly => role_provider.as_deref(),
            }
            .or(ctx.clean_default_provider_id());

            if let Some(spec) = effective_pid.and_then(|pid| lookup_pool_spec(&ctx.pool, pid))
            {
                let entry = to_pool_entry(spec);
                let chosen_model = resolve_model_for_provider_entry(
                    &entry,
                    validated.snap_model_override.as_deref(),
                    role_model.as_deref(),
                    role_provider.as_deref(),
                    ctx.clean_default_provider_id(),
                    ctx.clean_default_model_id(),
                    validated.snap_provider_id.as_deref(),
                );
                return build_admitted_for_pool_spec(
                    ctx,
                    &validated,
                    spec,
                    chosen_model,
                    role_cfg.as_ref(),
                );
            }

            if ctx.effective_provider_mode() != "fake"
                && ctx.default_base_url().trim().is_empty()
            {
                return Err(
                    "未配置全局默认 Provider，请在系统设置中配置全局默认 Provider。".to_string()
                );
            }

            let static_lookup = validated.snap_provider_id.as_deref().and_then(|pid| {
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
                &validated,
                selected_pid,
                static_lookup,
            ))
        }
    }
}

/// Single authoritative S10 provider/model/protocol selection chip.
#[compile_chips(typed)]
pub fn s10_provider_select<'a>(
) -> impl CompositeChip<ProviderRoutingContext, ProviderSelectRequest<'a>, AdmittedProviderSelect> {
    StaticChain::bind_chips(
        "S10ProviderSelect",
        "provider_select_request",
        "admitted_provider_select",
        [
            Chip::new(
                "ValidateProviderSelectInput",
                "provider_select_request",
                "validated_provider_select",
                Effect::Pure,
                validate_provider_select_input,
            ),
            Chip::new(
                "ResolveProviderEndpointPlan",
                "validated_provider_select",
                "admitted_provider_select",
                Effect::Pure,
                resolve_provider_endpoint_plan,
            ),
        ],
    )
}

