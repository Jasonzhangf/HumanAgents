//! Single authoritative owner for `ha-ui` Provider / Model / Effort / Fallback routing.
//!
//! Architecture invariants:
//! - Single consumer exit: [`resolve_active_provider_route`] computes the canonical effective
//!   route for the active scope/role (`UI_V2_PROVIDER_SCOPE_TABLE`), and [`lookup_project_override`]
//!   is the sole project-override lookup across both the session composer and settings drawer.
//! - Single write entry: [`apply_provider_route_mutation`] is the sole mutator of routing state
//!   (`project_provider_overrides`, `role_routing`, `default_provider_id`, `default_model_id`),
//!   always re-projecting `store.provider_model` via `sync_active_provider_model_from_scope` and
//!   returning a typed [`ProviderPersistPlan`] emitted solely by `live_sync::sync_provider_persist_plan`.

use crate::store::{
    ProjectProviderOverrideState, RoleRoutingSlot, UiV2AppStore, UiV2ProviderScope,
};

/// Canonical project-override lookup shared by runtime composer resolution and settings UI.
pub fn lookup_project_override<'a>(
    store: &'a UiV2AppStore,
    scope: &str,
) -> Option<(&'a str, &'a ProjectProviderOverrideState)> {
    let s = scope.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("global") || s.eq_ignore_ascii_case("ceo") {
        return None;
    }
    if let Some((k, v)) = store.project_provider_overrides.get_key_value(s) {
        return Some((k.as_str(), v));
    }
    let p_name = store
        .projects
        .iter()
        .find(|p| p.id == s || p.name.eq_ignore_ascii_case(s))
        .map(|p| p.name.as_str());
    if let Some(name) = p_name {
        if let Some((k, v)) = store.project_provider_overrides.get_key_value(name) {
            return Some((k.as_str(), v));
        }
    }
    store.project_provider_overrides.iter().find_map(|(k, v)| {
        let hit = k.eq_ignore_ascii_case(s)
            || p_name.is_some_and(|n| k.eq_ignore_ascii_case(n.trim()));
        hit.then_some((k.as_str(), v))
    })
}

/// Complete resolved view of the active session's Provider / Model / Effort route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveProviderRoute {
    pub scope: UiV2ProviderScope,
    pub role_key: &'static str,
    pub worker_role_key: &'static str,
    pub provider_id: String,
    pub provider_label: String,
    pub model: String,
    pub protocol: String,
    pub explicit_effort: String,
    pub effective_effort: String,
    pub worker_follows_manager: bool,
    pub worker_provider_id: String,
    pub worker_provider_label: String,
    pub worker_model: String,
    pub worker_effort: String,
    pub effective_worker_effort: String,
    pub active_scope_label: &'static str,
    pub is_project_override: bool,
    pub quota_summary: String,
    pub quota_healthy: bool,
    pub pool_matched: bool,
    pub unconfigured: bool,
}

fn clean_effort(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase())
}

fn built_in_role_effort(role_key: &str) -> Option<String> {
    crate::wire_tables::lookup_built_in_role_effort(role_key).map(str::to_string)
}

fn is_role_slot_empty(slot: &RoleRoutingSlot) -> bool {
    let strat = slot.failover_strategy.trim();
    slot.provider.trim().is_empty()
        && slot.model.trim().is_empty()
        && slot.effort.trim().is_empty()
        && slot.fallback_provider.trim().is_empty()
        && slot.fallback_model.trim().is_empty()
        && (strat.is_empty() || strat.eq_ignore_ascii_case("on_failure"))
}

fn is_project_override_empty(ov: &ProjectProviderOverrideState) -> bool {
    ov.default_provider.trim().is_empty()
        && ov.default_model.trim().is_empty()
        && ov.default_fallback_provider.trim().is_empty()
        && ov.default_fallback_model.trim().is_empty()
        && ov.default_failover_strategy.trim().is_empty()
        && ov.subagent_defaults.is_empty()
}

fn resolve_role_global_base(store: &UiV2AppStore, role_key: &str) -> (String, String, bool) {
    let slot = store.role_routing.get(role_key);
    let role_prov = slot
        .map(|c| c.provider.trim())
        .filter(|s| !s.is_empty());
    let pid = role_prov
        .map(ToString::to_string)
        .unwrap_or_else(|| store.default_provider_id.clone());
    let model = slot
        .map(|c| c.model.trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if pid == store.default_provider_id {
                store.default_model_id.clone()
            } else {
                String::new()
            }
        });
    (pid, model, role_prov.is_none())
}

/// Single authoritative read/consumer exit for the active session's effective provider route.
pub fn resolve_active_provider_route(store: &UiV2AppStore) -> EffectiveProviderRoute {
    let scope = store.resolve_active_provider_scope();
    let proj_ov = lookup_project_override(store, &store.active_project_id).map(|(_, ov)| ov);

    let (eff_pid, eff_model, is_project_override) = match scope {
        UiV2ProviderScope::Project => {
            if let Some(ov) = proj_ov {
                let has_model_override = !ov.default_provider.trim().is_empty()
                    || !ov.default_model.trim().is_empty();
                let pid = if !ov.default_provider.trim().is_empty() {
                    ov.default_provider.clone()
                } else {
                    store.default_provider_id.clone()
                };
                let model = if !ov.default_model.trim().is_empty() {
                    ov.default_model.clone()
                } else if !ov.default_provider.trim().is_empty() {
                    String::new()
                } else {
                    store.default_model_id.clone()
                };
                (pid, model, has_model_override)
            } else {
                (
                    store.default_provider_id.clone(),
                    store.default_model_id.clone(),
                    false,
                )
            }
        }
        UiV2ProviderScope::ProjectTechMaster => {
            let (g_pid, g_model, global_tm_inherits_prov) =
                resolve_role_global_base(store, "tech_master");
            if let Some(ov) = proj_ov {
                let has_model_override = ov
                    .subagent_defaults
                    .get("tech_master")
                    .is_some_and(|s| {
                        !s.provider.trim().is_empty() || !s.model.trim().is_empty()
                    })
                    || !ov.default_provider.trim().is_empty()
                    || !ov.default_model.trim().is_empty();
                let (base_pid, base_model) = if !ov.default_provider.trim().is_empty() {
                    (ov.default_provider.clone(), ov.default_model.clone())
                } else if !ov.default_model.trim().is_empty()
                    && (global_tm_inherits_prov || g_pid == store.default_provider_id)
                {
                    (g_pid, ov.default_model.clone())
                } else {
                    (g_pid, g_model)
                };
                if let Some(p_tm) = ov.subagent_defaults.get("tech_master") {
                    let p_prov = p_tm.provider.trim();
                    let p_model = p_tm.model.trim();
                    if !p_prov.is_empty() {
                        (p_prov.to_string(), p_model.to_string(), has_model_override)
                    } else if !p_model.is_empty() {
                        (base_pid, p_model.to_string(), has_model_override)
                    } else {
                        (base_pid, base_model, has_model_override)
                    }
                } else {
                    (base_pid, base_model, has_model_override)
                }
            } else {
                (g_pid, g_model, false)
            }
        }
        UiV2ProviderScope::Ceo => {
            let (pid, model, _) = resolve_role_global_base(store, "ceo");
            (pid, model, false)
        }
        UiV2ProviderScope::GlobalTechMaster => {
            let (pid, model, _) = resolve_role_global_base(store, "tech_master");
            (pid, model, false)
        }
        UiV2ProviderScope::Global => (
            store.default_provider_id.clone(),
            store.default_model_id.clone(),
            false,
        ),
    };

    let role_key = match scope {
        UiV2ProviderScope::ProjectTechMaster | UiV2ProviderScope::GlobalTechMaster => "tech_master",
        UiV2ProviderScope::Ceo => "ceo",
        UiV2ProviderScope::Project | UiV2ProviderScope::Global => "explicit",
    };
    let worker_role_key = match scope {
        UiV2ProviderScope::ProjectTechMaster | UiV2ProviderScope::GlobalTechMaster => {
            "tech_master_worker"
        }
        UiV2ProviderScope::Project | UiV2ProviderScope::Global | UiV2ProviderScope::Ceo => "worker",
    };
    let active_scope_label = match scope {
        UiV2ProviderScope::ProjectTechMaster | UiV2ProviderScope::GlobalTechMaster => "技术大师",
        UiV2ProviderScope::Ceo => "CEO",
        UiV2ProviderScope::Project | UiV2ProviderScope::Global => "交互 Agent",
    };

    let slot_has_model = |s: &RoleRoutingSlot| {
        !s.provider.trim().is_empty() || !s.model.trim().is_empty()
    };
    let (worker_follows_manager, raw_w_pid, raw_w_model) = match scope {
        UiV2ProviderScope::ProjectTechMaster => {
            let p_tmw = proj_ov.and_then(|ov| ov.subagent_defaults.get("tech_master_worker"));
            let p_tm = proj_ov.and_then(|ov| ov.subagent_defaults.get("tech_master"));
            let g_tmw = store.role_routing.get("tech_master_worker");
            if let Some(s) = p_tmw.filter(|s| slot_has_model(s)) {
                let wp = if !s.provider.trim().is_empty() {
                    s.provider.clone()
                } else {
                    eff_pid.clone()
                };
                (false, wp, s.model.clone())
            } else if p_tm.is_some_and(slot_has_model) {
                (true, eff_pid.clone(), eff_model.clone())
            } else if let Some(s) = g_tmw.filter(|s| slot_has_model(s)) {
                let wp = if !s.provider.trim().is_empty() {
                    s.provider.clone()
                } else {
                    eff_pid.clone()
                };
                (false, wp, s.model.clone())
            } else {
                (true, eff_pid.clone(), eff_model.clone())
            }
        }
        UiV2ProviderScope::GlobalTechMaster => {
            if let Some(s) = store
                .role_routing
                .get("tech_master_worker")
                .filter(|s| slot_has_model(s))
            {
                let wp = if !s.provider.trim().is_empty() {
                    s.provider.clone()
                } else {
                    eff_pid.clone()
                };
                (false, wp, s.model.clone())
            } else {
                (true, eff_pid.clone(), eff_model.clone())
            }
        }
        UiV2ProviderScope::Project => {
            let p_w = proj_ov.and_then(|ov| ov.subagent_defaults.get("worker"));
            let p_def_prov = proj_ov
                .map(|ov| ov.default_provider.trim())
                .is_some_and(|s| !s.is_empty());
            let g_w = store.role_routing.get("worker");
            if let Some(s) = p_w.filter(|s| slot_has_model(s)) {
                let wp = if !s.provider.trim().is_empty() {
                    s.provider.clone()
                } else {
                    eff_pid.clone()
                };
                (false, wp, s.model.clone())
            } else if p_def_prov {
                (true, eff_pid.clone(), eff_model.clone())
            } else if let Some(s) = g_w.filter(|s| slot_has_model(s)) {
                let wp = if !s.provider.trim().is_empty() {
                    s.provider.clone()
                } else {
                    eff_pid.clone()
                };
                (false, wp, s.model.clone())
            } else {
                (true, eff_pid.clone(), eff_model.clone())
            }
        }
        UiV2ProviderScope::Global | UiV2ProviderScope::Ceo => {
            if let Some(s) = store
                .role_routing
                .get("worker")
                .filter(|s| slot_has_model(s))
            {
                let wp = if !s.provider.trim().is_empty() {
                    s.provider.clone()
                } else {
                    eff_pid.clone()
                };
                (false, wp, s.model.clone())
            } else {
                (true, eff_pid.clone(), eff_model.clone())
            }
        }
    };

    let (worker_provider_id, worker_provider_label, worker_model) = if let Some(w_opt) = store
        .provider_pool
        .iter()
        .find(|p| p.id == raw_w_pid || p.label == raw_w_pid)
    {
        let wm = if !raw_w_model.trim().is_empty() {
            raw_w_model
        } else {
            w_opt.models.first().cloned().unwrap_or_default()
        };
        (w_opt.id.clone(), w_opt.label.clone(), wm)
    } else {
        (raw_w_pid.clone(), raw_w_pid, raw_w_model)
    };

    let proj_role_effort = proj_ov
        .and_then(|ov| ov.subagent_defaults.get(role_key))
        .and_then(|s| clean_effort(&s.effort));
    let global_role_effort = store
        .role_routing
        .get(role_key)
        .and_then(|s| clean_effort(&s.effort));
    let explicit_effort_opt = match scope {
        UiV2ProviderScope::Project | UiV2ProviderScope::ProjectTechMaster => proj_role_effort,
        UiV2ProviderScope::Ceo
        | UiV2ProviderScope::GlobalTechMaster
        | UiV2ProviderScope::Global => global_role_effort.clone(),
    };
    let built_in = built_in_role_effort(role_key);

    let proj_tmw_effort = (worker_role_key == "tech_master_worker")
        .then(|| {
            proj_ov
                .and_then(|ov| ov.subagent_defaults.get("tech_master_worker"))
                .and_then(|s| clean_effort(&s.effort))
        })
        .flatten();
    let global_tmw_effort = (worker_role_key == "tech_master_worker")
        .then(|| {
            store
                .role_routing
                .get("tech_master_worker")
                .and_then(|s| clean_effort(&s.effort))
        })
        .flatten();
    let proj_worker_effort = proj_tmw_effort.or_else(|| {
        proj_ov
            .and_then(|ov| ov.subagent_defaults.get("worker"))
            .and_then(|s| clean_effort(&s.effort))
    });
    let global_worker_effort = global_tmw_effort.or_else(|| {
        store
            .role_routing
            .get("worker")
            .and_then(|s| clean_effort(&s.effort))
    });
    let explicit_worker_opt = match scope {
        UiV2ProviderScope::Project | UiV2ProviderScope::ProjectTechMaster => proj_worker_effort,
        UiV2ProviderScope::Ceo
        | UiV2ProviderScope::GlobalTechMaster
        | UiV2ProviderScope::Global => global_worker_effort.clone(),
    };
    let worker_effort = explicit_worker_opt.clone().unwrap_or_default();
    let effective_worker_effort = explicit_worker_opt
        .or(global_worker_effort)
        .unwrap_or_else(|| "medium".to_string());

    let enabled_cnt = store.provider_pool.iter().filter(|p| p.enabled).count();
    if let Some(opt) = store
        .provider_pool
        .iter()
        .find(|p| p.id == eff_pid || p.label == eff_pid)
    {
        let model = if !eff_model.trim().is_empty() {
            eff_model
        } else {
            opt.models.first().cloned().unwrap_or_default()
        };
        let eff_worker_model = if worker_follows_manager {
            model.clone()
        } else {
            worker_model
        };
        let eff_worker_pid = if worker_follows_manager {
            opt.id.clone()
        } else {
            worker_provider_id
        };
        let eff_worker_label = if worker_follows_manager {
            opt.label.clone()
        } else {
            worker_provider_label
        };
        let prov_effort = clean_effort(&opt.effort);
        let effective_effort = explicit_effort_opt
            .clone()
            .or(global_role_effort)
            .or(prov_effort)
            .or(built_in)
            .unwrap_or_default();
        EffectiveProviderRoute {
            scope,
            role_key,
            worker_role_key,
            provider_id: opt.id.clone(),
            provider_label: opt.label.clone(),
            model,
            protocol: opt.protocol.clone(),
            explicit_effort: explicit_effort_opt.unwrap_or_default(),
            effective_effort,
            worker_follows_manager,
            worker_provider_id: eff_worker_pid,
            worker_provider_label: eff_worker_label,
            worker_model: eff_worker_model,
            worker_effort,
            effective_worker_effort,
            active_scope_label,
            is_project_override,
            quota_summary: opt.quota_note.clone(),
            quota_healthy: opt.healthy,
            pool_matched: true,
            unconfigured: false,
        }
    } else if enabled_cnt == 0 && !store.live_hydrating {
        EffectiveProviderRoute {
            scope,
            role_key,
            worker_role_key,
            provider_id: String::new(),
            provider_label: "未配置 Provider".to_string(),
            model: String::new(),
            protocol: String::new(),
            explicit_effort: String::new(),
            effective_effort: String::new(),
            worker_follows_manager: true,
            worker_provider_id: String::new(),
            worker_provider_label: String::new(),
            worker_model: String::new(),
            worker_effort,
            effective_worker_effort,
            active_scope_label,
            is_project_override,
            quota_summary: "请在设置中添加并启用 Provider".to_string(),
            quota_healthy: false,
            pool_matched: false,
            unconfigured: true,
        }
    } else {
        let effective_effort = explicit_effort_opt
            .clone()
            .or(global_role_effort)
            .or(built_in)
            .unwrap_or_default();
        EffectiveProviderRoute {
            scope,
            role_key,
            worker_role_key,
            provider_id: eff_pid.clone(),
            provider_label: eff_pid,
            model: eff_model,
            protocol: store.provider_model.active_protocol.clone(),
            explicit_effort: explicit_effort_opt.unwrap_or_default(),
            effective_effort,
            worker_follows_manager,
            worker_provider_id,
            worker_provider_label,
            worker_model,
            worker_effort,
            effective_worker_effort,
            active_scope_label,
            is_project_override,
            quota_summary: store.provider_model.quota_summary.clone(),
            quota_healthy: store.provider_model.quota_healthy,
            pool_matched: false,
            unconfigured: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderMutationTarget {
    ActiveSession,
    Explicit { scope: String, role: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderRouteMutation {
    SetModel {
        target: ProviderMutationTarget,
        provider_id: String,
        model: String,
    },
    ClearModel {
        target: ProviderMutationTarget,
    },
    ClearProjectOverride {
        project_id: String,
    },
    SetEffort {
        target: ProviderMutationTarget,
        effort: String,
    },
    SetWorkerEffort {
        effort: String,
    },
    SetWorkerModel {
        provider_id: String,
        model: String,
    },
    FollowManagerWorkerModel,
    SetFallback {
        target: ProviderMutationTarget,
        value: String,
    },
    SetRoleRoute {
        role: String,
        provider_id: String,
        model: String,
        failover_strategy: String,
        use_active_project_override: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderPersistPlan {
    ProjectOverride {
        project_id: String,
        clear: bool,
        sync_agent_key: Option<String>,
    },
    CeoOverride {
        sync_agent_key: Option<String>,
    },
    GlobalDefaults {
        include_global_defaults: bool,
        role_only: Option<String>,
        sync_agent_key: Option<String>,
    },
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderMutationOutcome {
    pub persist: ProviderPersistPlan,
    pub notice: Option<String>,
    pub close_open_cell: bool,
    pub close_effort_popover: bool,
}

fn normalize_effort_input(raw: &str) -> String {
    let eff = raw.trim().to_ascii_lowercase();
    if crate::wire_tables::is_inherit_effort_sentinel(&eff) {
        String::new()
    } else {
        eff
    }
}

fn sync_agent_key_for_project(store: &UiV2AppStore, project_id: &str) -> String {
    let prefix = format!("{project_id}:");
    let ak = store.active_agent_key.trim();
    if ak.starts_with(&prefix) {
        ak.to_string()
    } else {
        format!("{project_id}:explicit")
    }
}

fn sync_agent_key_for_global_or_ceo(store: &UiV2AppStore) -> String {
    let ak = store.active_agent_key.trim();
    if ak.is_empty() {
        store.ceo_agent_key.clone()
    } else {
        ak.to_string()
    }
}

fn apply_fallback_to_slot(slot: &mut RoleRoutingSlot, val: &str) {
    match crate::wire_tables::classify_fallback_input_directive(val) {
        crate::wire_tables::FallbackInputDirective::Disabled => {
            slot.failover_strategy = "disabled".to_string();
            slot.fallback_provider.clear();
            slot.fallback_model.clear();
        }
        crate::wire_tables::FallbackInputDirective::Clear => {
            slot.failover_strategy.clear();
            slot.fallback_provider.clear();
            slot.fallback_model.clear();
        }
        crate::wire_tables::FallbackInputDirective::Target(trimmed) => {
            let mut parts = trimmed.splitn(2, '|');
            let fb_p = parts.next().unwrap_or("").trim();
            let fb_m = parts.next().unwrap_or("").trim();
            slot.failover_strategy = if fb_p.is_empty() {
                String::new()
            } else {
                "on_failure".to_string()
            };
            slot.fallback_provider = fb_p.to_string();
            slot.fallback_model = fb_m.to_string();
        }
    }
}

fn prune_project_override_if_empty(store: &mut UiV2AppStore, project_id: &str) -> bool {
    let empty = store
        .project_provider_overrides
        .get(project_id)
        .is_some_and(is_project_override_empty);
    if empty {
        store.project_provider_overrides.remove(project_id);
    }
    empty
}

/// Single authoritative write entry for all Provider / Model / Effort / Fallback mutations.
pub fn apply_provider_route_mutation(
    store: &mut UiV2AppStore,
    mutation: ProviderRouteMutation,
) -> ProviderMutationOutcome {
    let mut outcome = ProviderMutationOutcome {
        persist: ProviderPersistPlan::None,
        notice: None,
        close_open_cell: false,
        close_effort_popover: false,
    };

    match mutation {
        ProviderRouteMutation::ClearProjectOverride { project_id } => {
            let pid = if project_id.trim().is_empty() {
                store.active_project_id.clone()
            } else {
                project_id.trim().to_string()
            };
            store.project_provider_overrides.remove(&pid);
            let sync_ak = (!pid.is_empty()).then(|| sync_agent_key_for_project(store, &pid));
            outcome.persist = if pid.is_empty() {
                ProviderPersistPlan::None
            } else {
                ProviderPersistPlan::ProjectOverride {
                    project_id: pid.clone(),
                    clear: true,
                    sync_agent_key: sync_ak,
                }
            };
            outcome.notice = Some(format!(
                "已清除项目 `{pid}` 的独立模型覆盖，恢复跟随全局路由"
            ));
        }
        ProviderRouteMutation::ClearModel { target } => match target {
            ProviderMutationTarget::ActiveSession => {
                let scope = store.resolve_active_provider_scope();
                match scope {
                    UiV2ProviderScope::Project | UiV2ProviderScope::ProjectTechMaster => {
                        let pid = store.active_project_id.clone();
                        if !pid.is_empty() && pid != "global" {
                            if let Some(ov) = store.project_provider_overrides.get_mut(&pid) {
                                if scope == UiV2ProviderScope::Project {
                                    ov.default_provider.clear();
                                    ov.default_model.clear();
                                } else {
                                    let mut drop_tm = false;
                                    if let Some(slot) = ov.subagent_defaults.get_mut("tech_master") {
                                        slot.provider.clear();
                                        slot.model.clear();
                                        drop_tm = is_role_slot_empty(slot);
                                    }
                                    if drop_tm {
                                        ov.subagent_defaults.remove("tech_master");
                                    }
                                }
                            }
                            let now_empty = prune_project_override_if_empty(store, &pid);
                            outcome.persist = ProviderPersistPlan::ProjectOverride {
                                project_id: pid.clone(),
                                clear: now_empty,
                                sync_agent_key: Some(sync_agent_key_for_project(store, &pid)),
                            };
                            outcome.notice = Some(if scope == UiV2ProviderScope::ProjectTechMaster {
                                format!("已恢复项目 `{pid}` 技术大师跟随默认路由")
                            } else {
                                format!("已恢复项目 `{pid}` 跟随全局默认")
                            });
                        }
                    }
                    UiV2ProviderScope::Ceo => {
                        if let Some(slot) = store.role_routing.get_mut("ceo") {
                            slot.provider.clear();
                            slot.model.clear();
                            if is_role_slot_empty(slot) {
                                store.role_routing.remove("ceo");
                            }
                        }
                        outcome.persist = ProviderPersistPlan::CeoOverride {
                            sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                        };
                        outcome.notice = Some("已恢复 CEO 跟随全局默认".to_string());
                    }
                    UiV2ProviderScope::GlobalTechMaster => {
                        if let Some(slot) = store.role_routing.get_mut("tech_master") {
                            slot.provider.clear();
                            slot.model.clear();
                            if is_role_slot_empty(slot) {
                                store.role_routing.remove("tech_master");
                            }
                        }
                        outcome.persist = ProviderPersistPlan::GlobalDefaults {
                            include_global_defaults: false,
                            role_only: Some("tech_master".to_string()),
                            sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                        };
                        outcome.notice = Some("已恢复技术大师跟随全局默认".to_string());
                    }
                    UiV2ProviderScope::Global => {
                        store.default_provider_id.clear();
                        store.default_model_id.clear();
                        outcome.persist = ProviderPersistPlan::GlobalDefaults {
                            include_global_defaults: true,
                            role_only: None,
                            sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                        };
                        outcome.notice = Some("已清除全局默认模型".to_string());
                    }
                }
            }
            ProviderMutationTarget::Explicit { scope, role } => {
                let sc = if scope.trim().is_empty() {
                    "global"
                } else {
                    scope.trim()
                };
                let rk = role.trim();
                outcome.close_open_cell = true;
                match crate::wire_tables::classify_provider_route_scope(sc) {
                    crate::wire_tables::ProviderRouteScopeTarget::Ceo => {
                        if let Some(slot) = store.role_routing.get_mut("ceo") {
                            slot.provider.clear();
                            slot.model.clear();
                            if is_role_slot_empty(slot) {
                                store.role_routing.remove("ceo");
                            }
                        }
                        outcome.persist = ProviderPersistPlan::CeoOverride {
                            sync_agent_key: None,
                        };
                    }
                    crate::wire_tables::ProviderRouteScopeTarget::Global => {
                        if rk == "default" {
                            store.default_provider_id.clear();
                            store.default_model_id.clear();
                        } else if let Some(slot) = store.role_routing.get_mut(rk) {
                            slot.provider.clear();
                            slot.model.clear();
                            if is_role_slot_empty(slot) {
                                store.role_routing.remove(rk);
                            }
                        }
                        outcome.persist = ProviderPersistPlan::GlobalDefaults {
                            include_global_defaults: rk == "default",
                            role_only: (rk != "default" && !rk.is_empty()).then(|| rk.to_string()),
                            sync_agent_key: None,
                        };
                    }
                    crate::wire_tables::ProviderRouteScopeTarget::Project(proj_sc) => {
                        if let Some(ov) = store.project_provider_overrides.get_mut(proj_sc) {
                            if rk == "default" {
                                ov.default_provider.clear();
                                ov.default_model.clear();
                            } else if let Some(slot) = ov.subagent_defaults.get_mut(rk) {
                                slot.provider.clear();
                                slot.model.clear();
                                if is_role_slot_empty(slot) {
                                    ov.subagent_defaults.remove(rk);
                                }
                            }
                        }
                        let now_empty = prune_project_override_if_empty(store, proj_sc);
                        outcome.persist = ProviderPersistPlan::ProjectOverride {
                            project_id: proj_sc.to_string(),
                            clear: now_empty,
                            sync_agent_key: None,
                        };
                    }
                }
                outcome.notice = Some(format!("已自动保存 {sc} · {rk}"));
            }
        },
        ProviderRouteMutation::SetModel {
            target,
            provider_id,
            model,
        } => {
            let pid = provider_id.trim();
            let raw_m = model.trim();
            let effective_model = if !raw_m.is_empty() && raw_m != "加载中..." {
                raw_m.to_string()
            } else {
                store
                    .provider_pool
                    .iter()
                    .find(|p| p.id == pid)
                    .and_then(|p| p.models.first().cloned())
                    .unwrap_or_default()
            };
            match target {
                ProviderMutationTarget::ActiveSession => {
                    let scope = store.resolve_active_provider_scope();
                    match scope {
                        UiV2ProviderScope::Project => {
                            let proj_id = store.active_project_id.clone();
                            let ov = store
                                .project_provider_overrides
                                .entry(proj_id.clone())
                                .or_default();
                            ov.default_provider = pid.to_string();
                            ov.default_model = effective_model.clone();
                            outcome.persist = ProviderPersistPlan::ProjectOverride {
                                project_id: proj_id.clone(),
                                clear: false,
                                sync_agent_key: Some(sync_agent_key_for_project(store, &proj_id)),
                            };
                        }
                        UiV2ProviderScope::ProjectTechMaster => {
                            let proj_id = store.active_project_id.clone();
                            let ov = store
                                .project_provider_overrides
                                .entry(proj_id.clone())
                                .or_default();
                            let slot = ov
                                .subagent_defaults
                                .entry("tech_master".to_string())
                                .or_default();
                            slot.provider = pid.to_string();
                            slot.model = effective_model.clone();
                            outcome.persist = ProviderPersistPlan::ProjectOverride {
                                project_id: proj_id.clone(),
                                clear: false,
                                sync_agent_key: Some(sync_agent_key_for_project(store, &proj_id)),
                            };
                        }
                        UiV2ProviderScope::Ceo => {
                            let slot = store.role_routing.entry("ceo".to_string()).or_default();
                            slot.provider = pid.to_string();
                            slot.model = effective_model.clone();
                            outcome.persist = ProviderPersistPlan::CeoOverride {
                                sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                            };
                        }
                        UiV2ProviderScope::GlobalTechMaster => {
                            let slot = store
                                .role_routing
                                .entry("tech_master".to_string())
                                .or_default();
                            slot.provider = pid.to_string();
                            slot.model = effective_model.clone();
                            outcome.persist = ProviderPersistPlan::GlobalDefaults {
                                include_global_defaults: false,
                                role_only: Some("tech_master".to_string()),
                                sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                            };
                        }
                        UiV2ProviderScope::Global => {
                            store.default_provider_id = pid.to_string();
                            store.default_model_id = effective_model.clone();
                            outcome.persist = ProviderPersistPlan::GlobalDefaults {
                                include_global_defaults: true,
                                role_only: None,
                                sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                            };
                        }
                    }
                    store.provider_ui_picker_provider = pid.to_string();
                    outcome.notice = Some(if effective_model.is_empty() {
                        format!("已切换至 {pid}")
                    } else {
                        format!("已切换至 {pid} / {effective_model}")
                    });
                }
                ProviderMutationTarget::Explicit { scope, role } => {
                    let sc = if scope.trim().is_empty() {
                        "global"
                    } else {
                        scope.trim()
                    };
                    let rk = role.trim();
                    outcome.close_open_cell = true;
                    match crate::wire_tables::classify_provider_route_scope(sc) {
                        crate::wire_tables::ProviderRouteScopeTarget::Ceo => {
                            let slot = store.role_routing.entry("ceo".to_string()).or_default();
                            slot.provider = pid.to_string();
                            slot.model = effective_model.clone();
                            outcome.persist = ProviderPersistPlan::CeoOverride {
                                sync_agent_key: None,
                            };
                        }
                        crate::wire_tables::ProviderRouteScopeTarget::Global => {
                            if rk == "default" {
                                store.default_provider_id = pid.to_string();
                                if !effective_model.is_empty() {
                                    store.default_model_id = effective_model.clone();
                                }
                            } else if !rk.is_empty() {
                                let slot = store.role_routing.entry(rk.to_string()).or_default();
                                slot.provider = pid.to_string();
                                slot.model = raw_m.to_string();
                            }
                            outcome.persist = ProviderPersistPlan::GlobalDefaults {
                                include_global_defaults: rk == "default",
                                role_only: (rk != "default" && !rk.is_empty()).then(|| rk.to_string()),
                                sync_agent_key: None,
                            };
                        }
                        crate::wire_tables::ProviderRouteScopeTarget::Project(proj_sc) => {
                            let ov = store
                                .project_provider_overrides
                                .entry(proj_sc.to_string())
                                .or_default();
                            if rk == "default" {
                                ov.default_provider = pid.to_string();
                                ov.default_model = raw_m.to_string();
                            } else if !rk.is_empty() {
                                let slot = ov.subagent_defaults.entry(rk.to_string()).or_default();
                                slot.provider = pid.to_string();
                                slot.model = raw_m.to_string();
                            }
                            outcome.persist = ProviderPersistPlan::ProjectOverride {
                                project_id: proj_sc.to_string(),
                                clear: false,
                                sync_agent_key: None,
                            };
                        }
                    }
                    outcome.notice = Some(if sc == "global" && rk == "default" {
                        if effective_model.is_empty() {
                            format!("已切换全局默认路由至 `{pid}`")
                        } else {
                            format!("已切换全局默认路由至 `{pid}` ({effective_model})")
                        }
                    } else {
                        format!("已自动保存 {sc} · {rk}")
                    });
                }
            }
        }
        ProviderRouteMutation::SetEffort { target, effort } => {
            let eff = normalize_effort_input(&effort);
            let disp = crate::micro_chips::resolve_v2_effort_display(&eff);
            match target {
                ProviderMutationTarget::ActiveSession => {
                    let scope = store.resolve_active_provider_scope();
                    outcome.close_effort_popover = true;
                    match scope {
                        UiV2ProviderScope::Project | UiV2ProviderScope::ProjectTechMaster => {
                            let proj_id = store.active_project_id.clone();
                            let role_key = if scope == UiV2ProviderScope::ProjectTechMaster {
                                "tech_master"
                            } else {
                                "explicit"
                            };
                            let ov = store
                                .project_provider_overrides
                                .entry(proj_id.clone())
                                .or_default();
                            let slot = ov
                                .subagent_defaults
                                .entry(role_key.to_string())
                                .or_default();
                            slot.effort = eff;
                            outcome.persist = ProviderPersistPlan::ProjectOverride {
                                project_id: proj_id.clone(),
                                clear: false,
                                sync_agent_key: Some(sync_agent_key_for_project(store, &proj_id)),
                            };
                        }
                        UiV2ProviderScope::Ceo => {
                            let slot = store.role_routing.entry("ceo".to_string()).or_default();
                            slot.effort = eff;
                            outcome.persist = ProviderPersistPlan::CeoOverride {
                                sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                            };
                        }
                        UiV2ProviderScope::GlobalTechMaster => {
                            let slot = store
                                .role_routing
                                .entry("tech_master".to_string())
                                .or_default();
                            slot.effort = eff;
                            outcome.persist = ProviderPersistPlan::GlobalDefaults {
                                include_global_defaults: false,
                                role_only: Some("tech_master".to_string()),
                                sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                            };
                        }
                        UiV2ProviderScope::Global => {
                            let slot = store
                                .role_routing
                                .entry("explicit".to_string())
                                .or_default();
                            slot.effort = eff;
                            outcome.persist = ProviderPersistPlan::GlobalDefaults {
                                include_global_defaults: false,
                                role_only: Some("explicit".to_string()),
                                sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                            };
                        }
                    }
                    outcome.notice = Some(format!("思考深度已设为：{}", disp.full_label));
                }
                ProviderMutationTarget::Explicit { scope, role } => {
                    let sc = if scope.trim().is_empty() {
                        "global"
                    } else {
                        scope.trim()
                    };
                    let rk = role.trim();
                    outcome.close_open_cell = true;
                    match crate::wire_tables::classify_provider_route_scope(sc) {
                        crate::wire_tables::ProviderRouteScopeTarget::Ceo => {
                            let slot = store.role_routing.entry("ceo".to_string()).or_default();
                            slot.effort = eff;
                            outcome.persist = ProviderPersistPlan::CeoOverride {
                                sync_agent_key: None,
                            };
                        }
                        crate::wire_tables::ProviderRouteScopeTarget::Global => {
                            let slot = store.role_routing.entry(rk.to_string()).or_default();
                            slot.effort = eff;
                            outcome.persist = ProviderPersistPlan::GlobalDefaults {
                                include_global_defaults: false,
                                role_only: (!rk.is_empty()).then(|| rk.to_string()),
                                sync_agent_key: None,
                            };
                        }
                        crate::wire_tables::ProviderRouteScopeTarget::Project(proj_sc) => {
                            let ov = store
                                .project_provider_overrides
                                .entry(proj_sc.to_string())
                                .or_default();
                            let slot = ov.subagent_defaults.entry(rk.to_string()).or_default();
                            slot.effort = eff;
                            outcome.persist = ProviderPersistPlan::ProjectOverride {
                                project_id: proj_sc.to_string(),
                                clear: false,
                                sync_agent_key: None,
                            };
                        }
                    }
                    outcome.notice = Some(format!("已自动保存 {sc} · {rk}"));
                }
            }
        }
        ProviderRouteMutation::SetWorkerEffort { effort } => {
            let eff = normalize_effort_input(&effort);
            let disp = crate::micro_chips::resolve_v2_effort_display(&eff);
            let scope = store.resolve_active_provider_scope();
            let w_role = if matches!(
                scope,
                UiV2ProviderScope::ProjectTechMaster | UiV2ProviderScope::GlobalTechMaster
            ) {
                "tech_master_worker"
            } else {
                "worker"
            };
            outcome.close_effort_popover = true;
            if matches!(
                scope,
                UiV2ProviderScope::Project | UiV2ProviderScope::ProjectTechMaster
            ) {
                let proj_id = store.active_project_id.clone();
                let ov = store
                    .project_provider_overrides
                    .entry(proj_id.clone())
                    .or_default();
                let slot = ov.subagent_defaults.entry(w_role.to_string()).or_default();
                slot.effort = eff;
                outcome.persist = ProviderPersistPlan::ProjectOverride {
                    project_id: proj_id,
                    clear: false,
                    sync_agent_key: None,
                };
            } else {
                let slot = store.role_routing.entry(w_role.to_string()).or_default();
                slot.effort = eff;
                outcome.persist = ProviderPersistPlan::GlobalDefaults {
                    include_global_defaults: false,
                    role_only: Some(w_role.to_string()),
                    sync_agent_key: None,
                };
            }
            outcome.notice = Some(format!("Spawn Worker 思考深度已设为：{}", disp.full_label));
        }
        ProviderRouteMutation::SetWorkerModel { provider_id, model } => {
            let pid = provider_id.trim();
            let raw_m = model.trim();
            let effective_model = if !raw_m.is_empty() && raw_m != "加载中..." {
                raw_m.to_string()
            } else {
                store
                    .provider_pool
                    .iter()
                    .find(|p| p.id == pid)
                    .and_then(|p| p.models.first().cloned())
                    .unwrap_or_default()
            };
            let scope = store.resolve_active_provider_scope();
            let w_role = if matches!(
                scope,
                UiV2ProviderScope::ProjectTechMaster | UiV2ProviderScope::GlobalTechMaster
            ) {
                "tech_master_worker"
            } else {
                "worker"
            };
            if !pid.is_empty() {
                if matches!(
                    scope,
                    UiV2ProviderScope::Project | UiV2ProviderScope::ProjectTechMaster
                ) {
                    let proj_id = store.active_project_id.clone();
                    let ov = store
                        .project_provider_overrides
                        .entry(proj_id.clone())
                        .or_default();
                    let slot = ov.subagent_defaults.entry(w_role.to_string()).or_default();
                    slot.provider = pid.to_string();
                    slot.model = effective_model.clone();
                    outcome.persist = ProviderPersistPlan::ProjectOverride {
                        project_id: proj_id.clone(),
                        clear: false,
                        sync_agent_key: Some(sync_agent_key_for_project(store, &proj_id)),
                    };
                } else {
                    let slot = store.role_routing.entry(w_role.to_string()).or_default();
                    slot.provider = pid.to_string();
                    slot.model = effective_model.clone();
                    outcome.persist = ProviderPersistPlan::GlobalDefaults {
                        include_global_defaults: false,
                        role_only: Some(w_role.to_string()),
                        sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                    };
                }
                store.provider_ui_picker_provider = pid.to_string();
                outcome.notice = Some(if effective_model.is_empty() {
                    format!("已固定 Worker 模型为 {pid}（即时生效）")
                } else {
                    format!("已固定 Worker 模型为 {pid} / {effective_model}（即时生效）")
                });
            }
        }
        ProviderRouteMutation::FollowManagerWorkerModel => {
            let scope = store.resolve_active_provider_scope();
            let w_role = if matches!(
                scope,
                UiV2ProviderScope::ProjectTechMaster | UiV2ProviderScope::GlobalTechMaster
            ) {
                "tech_master_worker"
            } else {
                "worker"
            };
            if matches!(
                scope,
                UiV2ProviderScope::Project | UiV2ProviderScope::ProjectTechMaster
            ) {
                let proj_id = store.active_project_id.clone();
                if let Some(ov) = store.project_provider_overrides.get_mut(&proj_id) {
                    let mut drop_slot = false;
                    if let Some(slot) = ov.subagent_defaults.get_mut(w_role) {
                        slot.provider.clear();
                        slot.model.clear();
                        drop_slot = is_role_slot_empty(slot);
                    }
                    if drop_slot {
                        ov.subagent_defaults.remove(w_role);
                    }
                }
                let now_empty = prune_project_override_if_empty(store, &proj_id);
                outcome.persist = ProviderPersistPlan::ProjectOverride {
                    project_id: proj_id.clone(),
                    clear: now_empty,
                    sync_agent_key: Some(sync_agent_key_for_project(store, &proj_id)),
                };
            } else {
                let mut drop_slot = false;
                if let Some(slot) = store.role_routing.get_mut(w_role) {
                    slot.provider.clear();
                    slot.model.clear();
                    drop_slot = is_role_slot_empty(slot);
                }
                if drop_slot {
                    store.role_routing.remove(w_role);
                }
                outcome.persist = ProviderPersistPlan::GlobalDefaults {
                    include_global_defaults: false,
                    role_only: Some(w_role.to_string()),
                    sync_agent_key: Some(sync_agent_key_for_global_or_ceo(store)),
                };
            }
            outcome.notice =
                Some("Worker 已设为跟随主模型（切换主模型即同步生效）".to_string());
        }
        ProviderRouteMutation::SetFallback { target, value } => {
            let (sc, rk) = match target {
                ProviderMutationTarget::Explicit { scope, role } => (scope, role),
                ProviderMutationTarget::ActiveSession => {
                    let s = store.resolve_active_provider_scope();
                    match s {
                        UiV2ProviderScope::Project => {
                            (store.active_project_id.clone(), "default".to_string())
                        }
                        UiV2ProviderScope::ProjectTechMaster => {
                            (store.active_project_id.clone(), "tech_master".to_string())
                        }
                        UiV2ProviderScope::Ceo => ("ceo".to_string(), "ceo".to_string()),
                        UiV2ProviderScope::GlobalTechMaster => {
                            ("global".to_string(), "tech_master".to_string())
                        }
                        UiV2ProviderScope::Global => ("global".to_string(), "default".to_string()),
                    }
                }
            };
            let sc_trim = if sc.trim().is_empty() {
                "global"
            } else {
                sc.trim()
            };
            let rk_trim = rk.trim();
            outcome.close_open_cell = true;
            match crate::wire_tables::classify_provider_route_scope(sc_trim) {
                crate::wire_tables::ProviderRouteScopeTarget::Ceo => {
                    let slot = store.role_routing.entry("ceo".to_string()).or_default();
                    apply_fallback_to_slot(slot, &value);
                    outcome.persist = ProviderPersistPlan::CeoOverride {
                        sync_agent_key: None,
                    };
                }
                crate::wire_tables::ProviderRouteScopeTarget::Global => {
                    if rk_trim == "default" {
                        match crate::wire_tables::classify_fallback_input_directive(&value) {
                            crate::wire_tables::FallbackInputDirective::Disabled
                            | crate::wire_tables::FallbackInputDirective::Clear => {
                                store.default_fallback_provider.clear();
                                store.default_fallback_model.clear();
                            }
                            crate::wire_tables::FallbackInputDirective::Target(t) => {
                                let mut parts = t.splitn(2, '|');
                                store.default_fallback_provider =
                                    parts.next().unwrap_or("").trim().to_string();
                                store.default_fallback_model =
                                    parts.next().unwrap_or("").trim().to_string();
                            }
                        }
                    } else if !rk_trim.is_empty() {
                        let slot = store.role_routing.entry(rk_trim.to_string()).or_default();
                        apply_fallback_to_slot(slot, &value);
                    }
                    outcome.persist = ProviderPersistPlan::GlobalDefaults {
                        include_global_defaults: rk_trim == "default",
                        role_only: (rk_trim != "default" && !rk_trim.is_empty())
                            .then(|| rk_trim.to_string()),
                        sync_agent_key: None,
                    };
                }
                crate::wire_tables::ProviderRouteScopeTarget::Project(proj_sc) => {
                    let ov = store
                        .project_provider_overrides
                        .entry(proj_sc.to_string())
                        .or_default();
                    if rk_trim == "default" {
                        match crate::wire_tables::classify_fallback_input_directive(&value) {
                            crate::wire_tables::FallbackInputDirective::Disabled => {
                                ov.default_failover_strategy = "disabled".to_string();
                                ov.default_fallback_provider.clear();
                                ov.default_fallback_model.clear();
                            }
                            crate::wire_tables::FallbackInputDirective::Clear => {
                                ov.default_failover_strategy.clear();
                                ov.default_fallback_provider.clear();
                                ov.default_fallback_model.clear();
                            }
                            crate::wire_tables::FallbackInputDirective::Target(t) => {
                                let mut parts = t.splitn(2, '|');
                                let fb_p = parts.next().unwrap_or("").trim();
                                let fb_m = parts.next().unwrap_or("").trim();
                                ov.default_failover_strategy = if fb_p.is_empty() {
                                    String::new()
                                } else {
                                    "on_failure".to_string()
                                };
                                ov.default_fallback_provider = fb_p.to_string();
                                ov.default_fallback_model = fb_m.to_string();
                            }
                        }
                    } else if !rk_trim.is_empty() {
                        let slot = ov
                            .subagent_defaults
                            .entry(rk_trim.to_string())
                            .or_default();
                        apply_fallback_to_slot(slot, &value);
                    }
                    outcome.persist = ProviderPersistPlan::ProjectOverride {
                        project_id: proj_sc.to_string(),
                        clear: false,
                        sync_agent_key: None,
                    };
                }
            }
            outcome.notice = Some(format!("已自动保存 {sc_trim} · {rk_trim}"));
        }
        ProviderRouteMutation::SetRoleRoute {
            role,
            provider_id,
            model,
            failover_strategy,
            use_active_project_override,
        } => {
            let rk = role.trim();
            let pid = provider_id.trim();
            let m = model.trim();
            let fo = if failover_strategy.trim() == "disabled" {
                "disabled"
            } else {
                "on_failure"
            };
            if !rk.is_empty() && !pid.is_empty() {
                if use_active_project_override
                    && !store.active_project_id.trim().is_empty()
                    && !store.active_project_id.eq_ignore_ascii_case("global")
                {
                    let proj_id = store.active_project_id.clone();
                    let ov = store
                        .project_provider_overrides
                        .entry(proj_id.clone())
                        .or_default();
                    let slot = ov.subagent_defaults.entry(rk.to_string()).or_default();
                    slot.provider = pid.to_string();
                    slot.model = m.to_string();
                    slot.failover_strategy = fo.to_string();
                    outcome.persist = ProviderPersistPlan::ProjectOverride {
                        project_id: proj_id,
                        clear: false,
                        sync_agent_key: None,
                    };
                } else {
                    let slot = store.role_routing.entry(rk.to_string()).or_default();
                    slot.provider = pid.to_string();
                    slot.model = m.to_string();
                    slot.failover_strategy = fo.to_string();
                    outcome.persist = ProviderPersistPlan::GlobalDefaults {
                        include_global_defaults: false,
                        role_only: Some(rk.to_string()),
                        sync_agent_key: None,
                    };
                }
                outcome.notice = Some(format!(
                    "已更新角色 `{rk}` 路由：{pid} / {} ({})",
                    if m.is_empty() { "默认模型" } else { m },
                    if fo == "disabled" {
                        "禁止回退"
                    } else {
                        "故障回退"
                    }
                ));
            }
        }
    }

    if outcome.close_open_cell {
        store.provider_ui_open_cell = None;
    }
    if outcome.close_effort_popover {
        store.composer_effort_open = false;
    }
    store.sync_active_provider_model_from_scope();
    outcome
}
