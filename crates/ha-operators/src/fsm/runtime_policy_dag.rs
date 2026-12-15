//! Typed Subject Chip Registry & Live-Modifiable Permission Policy Overlay.
//!
//! Capabilities in this module:
//! 1. Live export of all S1–S9 `CompositeChip` pipelines (`subjectChips`) via
//!    `export_runtime_dag_tables_json()`, replacing legacy `dag_engine` tables.
//! 2. `RuntimePolicyTableOverride`: structured, fail-closed runtime overlay on top of
//!    `ROLE_SCOPE_AND_TOOL_TABLE` and `APPROVAL_AUTHORITY_TABLE`.

use super::approval_policy_op::{
    export_approval_authority_matrix_json, is_role_workspace_sandbox_unrestricted,
    lookup_approval_policy, lookup_role_scope_and_tool, resolve_role_profile_id,
    should_extend_sandbox_with_write_scope, ApprovalRouteTarget, ApprovalTrigger, RoleProfileId,
    ToolConfigAuthority,
};
use crate::chip::{ChipStepMeta, CompositeChip};
use crate::subjects::{
    s1_governance::{S1_POLICY_GOVERNANCE, S1_WORKSPACE_CREATE},
    s2_archive::{S2_BUG_CREATE, S2_BUG_DISPATCH, S2_BUG_TRANSITION},
    s3_commitment::{S3_TICKET_CREATE_ADMISSION, S3_TICKET_DISPATCH, S3_TICKET_SETTLEMENT},
    s4_execution::{S4_TASK_CREATE_ADMISSION, S4_TASK_MUTATION, S4_TASK_WAKEUP},
    s5_turn_verification::{S5_REVIEW_ACCEPTANCE, S5_STREAM_STEP_ROUTE, S5_TOOL_EXEC_GATE},
    s6_escalation_intake::{S6_ESCALATION_TRIAGE, S6_INBOX_INTAKE},
    s7_patrol_telemetry::{S7_PATROL_INGEST, S7_WATCHDOG_SWEEP},
    s8_knowledge_design::{S8_DESIGN_ADMISSION, S8_MEMORY_SETTLEMENT},
    s9_edge_channels::{S9_CLUSTER_ROUTE, S9_QQBOT_INBOUND},
};
use ha_types::{ConsoleAgentRole, SubagentRole};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// All 9 Subjects (S1..S9) execute through compiled `TypedChip` / `CompositeChip` pipelines in
// `crates/ha-operators/src/subjects/`; legacy `dag_engine` runtime tables have been removed.

fn export_subject_chip_json(chip_name: &str, subject_id: &str, steps: &[ChipStepMeta]) -> Value {
    let mut mermaid = String::from("flowchart TD\n");
    for s in steps {
        mermaid.push_str(&format!(
            "    {}[\"{}<br/>{} -> {}\"]\n",
            s.name, s.name, s.input_port, s.output_port
        ));
    }
    for pair in steps.windows(2) {
        mermaid.push_str(&format!(
            "    {} -->|{}| {}\n",
            pair[0].name, pair[0].output_port, pair[1].name
        ));
    }
    let steps_json: Vec<Value> = steps
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "inputPort": s.input_port,
                "outputPort": s.output_port,
                "effect": format!("{:?}", s.effect),
            })
        })
        .collect();
    json!({
        "name": chip_name,
        "subject": subject_id,
        "entryPort": steps.first().map(|s| s.input_port).unwrap_or(""),
        "exitPort": steps.last().map(|s| s.output_port).unwrap_or(""),
        "steps": steps_json,
        "mermaid": mermaid,
    })
}

fn all_subject_chip_specs() -> Vec<(&'static str, &'static str, Vec<ChipStepMeta>)> {
    vec![
        (S1_POLICY_GOVERNANCE.name(), "S1_WORKSPACE_GOVERNANCE", S1_POLICY_GOVERNANCE.inspect()),
        (S1_WORKSPACE_CREATE.name(), "S1_WORKSPACE_GOVERNANCE", S1_WORKSPACE_CREATE.inspect()),
        (S2_BUG_CREATE.name(), "S2_ARCHIVE", S2_BUG_CREATE.inspect()),
        (S2_BUG_TRANSITION.name(), "S2_ARCHIVE", S2_BUG_TRANSITION.inspect()),
        (S2_BUG_DISPATCH.name(), "S2_ARCHIVE", S2_BUG_DISPATCH.inspect()),
        (S3_TICKET_CREATE_ADMISSION.name(), "S3_COMMITMENT", S3_TICKET_CREATE_ADMISSION.inspect()),
        (S3_TICKET_DISPATCH.name(), "S3_COMMITMENT", S3_TICKET_DISPATCH.inspect()),
        (S3_TICKET_SETTLEMENT.name(), "S3_COMMITMENT", S3_TICKET_SETTLEMENT.inspect()),
        (S4_TASK_CREATE_ADMISSION.name(), "S4_EXECUTION", S4_TASK_CREATE_ADMISSION.inspect()),
        (S4_TASK_WAKEUP.name(), "S4_EXECUTION", S4_TASK_WAKEUP.inspect()),
        (S4_TASK_MUTATION.name(), "S4_EXECUTION", S4_TASK_MUTATION.inspect()),
        (S5_TOOL_EXEC_GATE.name(), "S5_TURN_VERIFICATION", S5_TOOL_EXEC_GATE.inspect()),
        (S5_STREAM_STEP_ROUTE.name(), "S5_TURN_VERIFICATION", S5_STREAM_STEP_ROUTE.inspect()),
        (S5_REVIEW_ACCEPTANCE.name(), "S5_TURN_VERIFICATION", S5_REVIEW_ACCEPTANCE.inspect()),
        (S6_ESCALATION_TRIAGE.name(), "S6_ESCALATION_INTAKE", S6_ESCALATION_TRIAGE.inspect()),
        (S6_INBOX_INTAKE.name(), "S6_ESCALATION_INTAKE", S6_INBOX_INTAKE.inspect()),
        (S7_WATCHDOG_SWEEP.name(), "S7_PATROL_TELEMETRY", S7_WATCHDOG_SWEEP.inspect()),
        (S7_PATROL_INGEST.name(), "S7_PATROL_TELEMETRY", S7_PATROL_INGEST.inspect()),
        (S8_MEMORY_SETTLEMENT.name(), "S8_KNOWLEDGE_DESIGN", S8_MEMORY_SETTLEMENT.inspect()),
        (S8_DESIGN_ADMISSION.name(), "S8_KNOWLEDGE_DESIGN", S8_DESIGN_ADMISSION.inspect()),
        (S9_QQBOT_INBOUND.name(), "S9_EDGE_CHANNELS", S9_QQBOT_INBOUND.inspect()),
        (S9_CLUSTER_ROUTE.name(), "S9_EDGE_CHANNELS", S9_CLUSTER_ROUTE.inspect()),
    ]
}

/// Exports the complete S1–S9 `CompositeChip` registry (`subjectChips`).
pub fn export_runtime_dag_tables_json() -> Value {
    let subject_chips: Vec<Value> = all_subject_chip_specs()
        .into_iter()
        .map(|(name, subject, steps)| export_subject_chip_json(name, subject, &steps))
        .collect();
    json!({
        "ok": true,
        "engine": "typed_composite_chip_sese_v2",
        "tables": [],
        "subjectChips": subject_chips,
    })
}

// ---------------------------------------------------------------------------
// 3. Live-Modifiable Permission & Approval Policy Overlay
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRouteOverrideRule {
    pub role: ConsoleAgentRole,
    pub trigger: ApprovalTrigger,
    pub route: ApprovalRouteTarget,
    pub requires_human: bool,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPolicyOverride {
    /// Project-scoped workspace sandbox exemption overrides per `ConsoleAgentRole`.
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Project-scoped `writeScope` sandbox extension overrides per `RoleProfileId`.
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Project-scoped `(role, trigger) -> (route, requires_human)` routing overrides.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyMutationScope<'a> {
    Global,
    Project(&'a str),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimePolicyTableOverride {
    /// Dynamically override workspace sandbox exemption per `ConsoleAgentRole`
    /// (key: `ceo` | `explicit` | `implicit` | `memory` | `patrol` | `auditor`).
    #[serde(default)]
    pub role_sandbox_unrestricted: BTreeMap<String, bool>,
    /// Dynamically override whether `writeScope` extends sandbox per `RoleProfileId`
    /// (key: snake_case `RoleProfileId`, e.g. `worker`, `implicit`, `planner`).
    #[serde(default)]
    pub role_write_scope_extends_sandbox: BTreeMap<String, bool>,
    /// Dynamically override `(role, trigger) -> (route, requires_human)` routing entries.
    #[serde(default)]
    pub approval_route_overrides: Vec<ApprovalRouteOverrideRule>,
    /// Per-project dynamic policy overrides managed by each project's Explicit Agent (or CEO).
    #[serde(default)]
    pub project_overrides: BTreeMap<String, ProjectPolicyOverride>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub updated_by: Option<String>,
}

fn role_key(role: ConsoleAgentRole) -> &'static str {
    match role {
        ConsoleAgentRole::Ceo => "ceo",
        ConsoleAgentRole::Explicit => "explicit",
        ConsoleAgentRole::Implicit => "implicit",
        ConsoleAgentRole::Memory => "memory",
        ConsoleAgentRole::Patrol => "patrol",
        ConsoleAgentRole::Auditor => "auditor",
    }
}

fn parse_role_key(key: &str) -> Result<ConsoleAgentRole, String> {
    match key {
        "ceo" => Ok(ConsoleAgentRole::Ceo),
        "explicit" => Ok(ConsoleAgentRole::Explicit),
        "implicit" => Ok(ConsoleAgentRole::Implicit),
        "memory" => Ok(ConsoleAgentRole::Memory),
        "patrol" => Ok(ConsoleAgentRole::Patrol),
        "auditor" => Ok(ConsoleAgentRole::Auditor),
        other => Err(format!("unknown ConsoleAgentRole key `{other}`")),
    }
}

fn profile_key(profile: RoleProfileId) -> String {
    serde_json::to_value(profile)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn parse_profile_key(key: &str) -> Result<RoleProfileId, String> {
    serde_json::from_value(Value::String(key.to_string()))
        .map_err(|_| format!("unknown RoleProfileId key `{key}`"))
}

fn validate_policy_fields(
    scope_label: &str,
    role_sandbox_unrestricted: &BTreeMap<String, bool>,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
    approval_route_overrides: &[ApprovalRouteOverrideRule],
) -> Result<(), String> {
    for key in role_sandbox_unrestricted.keys() {
        parse_role_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for key in role_write_scope_extends_sandbox.keys() {
        parse_profile_key(key).map_err(|e| format!("{scope_label}: {e}"))?;
    }
    for (idx, rule) in approval_route_overrides.iter().enumerate() {
        if rule.trigger == ApprovalTrigger::DestructiveCapability
            && rule.route == ApprovalRouteTarget::SelfDecideNoApproval
        {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: DestructiveCapability cannot be overridden to self_decide_no_approval"
            ));
        }
        if approval_route_overrides[idx + 1..]
            .iter()
            .any(|other| other.role == rule.role && other.trigger == rule.trigger)
        {
            return Err(format!(
                "{scope_label}.approvalRouteOverrides[{idx}]: duplicate override for ({:?}, {:?})",
                rule.role, rule.trigger
            ));
        }
    }
    Ok(())
}

fn validate_worker_write_scope_extension(
    scope_label: &str,
    role_write_scope_extends_sandbox: &BTreeMap<String, bool>,
) -> Result<(), String> {
    let worker_key = profile_key(RoleProfileId::Worker);
    if role_write_scope_extends_sandbox
        .get(&worker_key)
        .copied()
        .unwrap_or(false)
    {
        return Err(format!(
            "{scope_label}.roleWriteScopeExtendsSandbox[worker]: Worker writeScope cannot extend the workspace sandbox"
        ));
    }
    Ok(())
}

/// Fail-closed validation for a single project's dynamic policy override.
pub fn validate_project_policy_override(
    project_id: &str,
    ov: &ProjectPolicyOverride,
) -> Result<(), String> {
    let pid = project_id.trim();
    if pid.is_empty() || pid == ha_types::DEFAULT_GLOBAL_PROJECT_ID {
        return Err(format!("invalid project policy target `{project_id}`"));
    }
    validate_policy_fields(
        &format!("projectOverrides[{pid}]"),
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    validate_worker_write_scope_extension(
        &format!("projectOverrides[{pid}]"),
        &ov.role_write_scope_extends_sandbox,
    )
}

/// Scope-bound authority guard driven by `ROLE_SCOPE_AND_TOOL_TABLE`:
/// - `CEO` (`FullGlobalAndProject`): may mutate `Global` and any `Project(pid)`.
/// - `Explicit` (`ProjectLocal` + `can_approve_internal`): may mutate ONLY its own `Project(pid)`.
/// - All other roles: Fail-Closed denied.
pub fn authorize_policy_table_mutation(
    actor_role: ConsoleAgentRole,
    actor_project_id: Option<&str>,
    target_scope: PolicyMutationScope<'_>,
) -> Result<(), String> {
    let profile = resolve_role_profile_id(actor_role, None, false, false);
    let rule = lookup_role_scope_and_tool(profile);
    match rule.tool_config_authority {
        ToolConfigAuthority::FullGlobalAndProject => Ok(()),
        ToolConfigAuthority::ProjectLocal if rule.can_approve_internal => match target_scope {
            PolicyMutationScope::Global => Err(
                "项目显式 Agent 仅可管理本项目的权限策略表，无权修改全局策略表（全局权限归 CEO）"
                    .to_string(),
            ),
            PolicyMutationScope::Project(target_pid) => {
                let target_pid = target_pid.trim();
                let own_pid = actor_project_id.map(str::trim).filter(|s| !s.is_empty());
                if target_pid.is_empty() {
                    return Err("target projectId 不能为空".to_string());
                }
                if own_pid == Some(target_pid) {
                    Ok(())
                } else {
                    Err(format!(
                        "越权拒绝：当前显式 Agent 仅归属项目 `{}`，无权修改项目 `{target_pid}` 的访问权限",
                        own_pid.unwrap_or("<unknown>")
                    ))
                }
            }
        },
        _ => Err(format!(
            "角色 {:?} 无动态修改权限策略表的权限（仅 CEO 可改全局/跨项目，项目显式 Agent 可改本项目）",
            actor_role
        )),
    }
}

/// Fail-closed validation for dynamic runtime policy table updates.
/// Rejects unknown role/profile keys, duplicate `(role, trigger)` overrides, or
/// overriding `DestructiveCapability` to `SelfDecideNoApproval` (hard safety invariant).
pub fn validate_runtime_policy_override(ov: &RuntimePolicyTableOverride) -> Result<(), String> {
    validate_policy_fields(
        "global",
        &ov.role_sandbox_unrestricted,
        &ov.role_write_scope_extends_sandbox,
        &ov.approval_route_overrides,
    )?;
    validate_worker_write_scope_extension("global", &ov.role_write_scope_extends_sandbox)?;
    for (pid, pov) in &ov.project_overrides {
        validate_project_policy_override(pid, pov)?;
    }
    Ok(())
}

fn project_policy<'a>(
    project_id: Option<&str>, overrides: &'a RuntimePolicyTableOverride,
) -> Option<&'a ProjectPolicyOverride> {
    project_id.map(str::trim).filter(|s| !s.is_empty())
        .and_then(|id| overrides.project_overrides.get(id))
}

fn policy_flag(project: Option<&bool>, global: Option<&bool>, baseline: bool) -> bool {
    let layers = [project, global, Some(&baseline)];
    *crate::table_rows::ordered(&layers, |value| value.is_some())
        .copied().flatten().expect("compiled policy baseline")
}

/// Resolves whether a role bypasses workspace path sandbox, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_role_sandbox_unrestricted_for_project(
    role: ConsoleAgentRole,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let rk = role_key(role);
    policy_flag(
        project_policy(project_id, overrides).and_then(|p| p.role_sandbox_unrestricted.get(rk)),
        overrides.role_sandbox_unrestricted.get(rk),
        is_role_workspace_sandbox_unrestricted(role),
    )
}

/// Resolves whether a role bypasses workspace path sandbox (global scope).
pub fn resolve_effective_role_sandbox_unrestricted(
    role: ConsoleAgentRole,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    resolve_effective_role_sandbox_unrestricted_for_project(role, None, overrides)
}

/// Resolves whether `writeScope` extends sandbox roots, applying project override ->
/// global override -> compiled baseline in strict precedence order.
pub fn resolve_effective_write_scope_extends_sandbox_for_project(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    let profile = resolve_role_profile_id(role, subagent_role, is_design_agent, false);
    if profile == RoleProfileId::Worker {
        return false;
    }
    let pk = profile_key(profile);
    policy_flag(
        project_policy(project_id, overrides).and_then(|p| p.role_write_scope_extends_sandbox.get(&pk)),
        overrides.role_write_scope_extends_sandbox.get(&pk),
        should_extend_sandbox_with_write_scope(role, subagent_role, is_design_agent),
    )
}

/// Resolves whether `writeScope` extends sandbox roots (global scope).
pub fn resolve_effective_write_scope_extends_sandbox(
    role: ConsoleAgentRole,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    overrides: &RuntimePolicyTableOverride,
) -> bool {
    resolve_effective_write_scope_extends_sandbox_for_project(
        role,
        subagent_role,
        is_design_agent,
        None,
        overrides,
    )
}

/// Resolves `(ApprovalRouteTarget, requires_human)` for `(role, trigger)`, applying project override ->
/// global override -> compiled baseline.
pub fn resolve_effective_approval_route_for_project(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
    project_id: Option<&str>,
    overrides: &RuntimePolicyTableOverride,
) -> (ApprovalRouteTarget, bool) {
    let project = project_policy(project_id, overrides);
    let lookup = |rules: &[ApprovalRouteOverrideRule]| {
        appsdk_table_engine::find_rule(rules, |r| r.role == role && r.trigger == trigger)
            .map(|row| row.map(|r| (r.route, r.requires_human)))
    };
    let layers = [
        lookup(project.map_or(&[], |p| p.approval_route_overrides.as_slice())),
        lookup(&overrides.approval_route_overrides),
        Ok(lookup_approval_policy(role, trigger).map(|r| (r.route, r.requires_human))),
    ];
    crate::table_rows::ordered(&layers, |layer| !matches!(layer, Ok(None)))
        .and_then(|layer| layer.ok().flatten())
        .unwrap_or((ApprovalRouteTarget::Forbidden, false))
}

/// Resolves `(ApprovalRouteTarget, requires_human)` for `(role, trigger)` (global scope).
pub fn resolve_effective_approval_route(
    role: ConsoleAgentRole,
    trigger: ApprovalTrigger,
    overrides: &RuntimePolicyTableOverride,
) -> (ApprovalRouteTarget, bool) {
    resolve_effective_approval_route_for_project(role, trigger, None, overrides)
}

/// Exports the combined compiled baseline + live runtime policy overrides.
pub fn export_effective_policy_table_json(overrides: &RuntimePolicyTableOverride) -> Value {
    json!({
        "ok": true,
        "baseline": export_approval_authority_matrix_json(),
        "runtimeOverrides": overrides,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_executable_dags_pass_sese_validation() {
        for (name, _subject, steps) in all_subject_chip_specs() {
            crate::chip::verify_port_wiring(&steps)
                .unwrap_or_else(|e| panic!("subject chip {name} port wiring failed: {e}"));
        }

        let exported = export_runtime_dag_tables_json();
        assert_eq!(exported["engine"], "typed_composite_chip_sese_v2");
        assert_eq!(exported["tables"].as_array().map(|a| a.len()), Some(0));
        assert_eq!(
            exported["subjectChips"].as_array().map(|a| a.len()),
            Some(22)
        );
    }

    #[test]
    fn runtime_policy_override_dynamically_updates_sandbox_and_rejects_unsafe_rules() {
        let mut ov = RuntimePolicyTableOverride::default();
        assert!(!resolve_effective_role_sandbox_unrestricted(
            ConsoleAgentRole::Implicit,
            &ov
        ));
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        validate_runtime_policy_override(&ov).expect("valid role override must pass");
        assert!(resolve_effective_role_sandbox_unrestricted(
            ConsoleAgentRole::Implicit,
            &ov
        ));
        let local = ov.project_overrides.entry("local".into()).or_default();
        local.role_sandbox_unrestricted.insert("implicit".into(), false);
        assert!(!resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit, Some("local"), &ov,
        ));
        assert!(resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit, Some("other"), &ov,
        ));

        // Unknown role must fail closed.
        let mut bad_role = RuntimePolicyTableOverride::default();
        bad_role
            .role_sandbox_unrestricted
            .insert("nonexistent_role".to_string(), true);
        assert!(validate_runtime_policy_override(&bad_role).is_err());

        // DestructiveCapability cannot be bypassed via runtime override.
        let bad_destructive = RuntimePolicyTableOverride {
            approval_route_overrides: vec![ApprovalRouteOverrideRule {
                role: ConsoleAgentRole::Implicit,
                trigger: ApprovalTrigger::DestructiveCapability,
                route: ApprovalRouteTarget::SelfDecideNoApproval,
                requires_human: false,
                rationale: "attempt bypass".to_string(),
            }],
            ..Default::default()
        };
        assert!(validate_runtime_policy_override(&bad_destructive).is_err());
    }

    #[test]
    fn worker_write_scope_override_cannot_extend_sandbox_globally_or_per_project() {
        let worker_profile = resolve_role_profile_id(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            false,
        );
        let worker_key = profile_key(worker_profile);

        let mut global_override = RuntimePolicyTableOverride::default();
        global_override
            .role_write_scope_extends_sandbox
            .insert(worker_key.clone(), true);
        assert!(validate_runtime_policy_override(&global_override).is_err());
        assert!(!resolve_effective_write_scope_extends_sandbox_for_project(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            Some("p1"),
            &global_override,
        ));

        let mut project_override = RuntimePolicyTableOverride::default();
        let mut project_policy = ProjectPolicyOverride::default();
        project_policy
            .role_write_scope_extends_sandbox
            .insert(worker_key, true);
        assert!(validate_project_policy_override("p1", &project_policy).is_err());
        project_override
            .project_overrides
            .insert("p1".into(), project_policy);
        assert!(!resolve_effective_write_scope_extends_sandbox_for_project(
            ConsoleAgentRole::Implicit,
            Some(SubagentRole::Worker),
            false,
            Some("p1"),
            &project_override,
        ));
    }

    #[test]
    fn scope_bound_policy_mutation_authority_enforces_ceo_global_and_explicit_own_project() {
        // CEO has Global + any project authority
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Global,
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Ceo,
            Some("global"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());

        // Project Explicit Agent can ONLY manage its own project
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("mac-wechat-auto"),
        )
        .is_ok());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Global,
        )
        .is_err());
        assert!(authorize_policy_table_mutation(
            ConsoleAgentRole::Explicit,
            Some("mac-wechat-auto"),
            PolicyMutationScope::Project("humanagent"),
        )
        .is_err());

        // Implicit / Patrol / Memory / Auditor cannot mutate policy tables
        for denied_role in [
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Patrol,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Auditor,
        ] {
            assert!(authorize_policy_table_mutation(
                denied_role,
                Some("mac-wechat-auto"),
                PolicyMutationScope::Project("mac-wechat-auto"),
            )
            .is_err());
        }

        // Project override takes precedence over global override for that project only
        let mut ov = RuntimePolicyTableOverride::default();
        ov.role_sandbox_unrestricted
            .insert("implicit".to_string(), false);
        let mut proj_ov = ProjectPolicyOverride::default();
        proj_ov
            .role_sandbox_unrestricted
            .insert("implicit".to_string(), true);
        ov.project_overrides
            .insert("mac-wechat-auto".to_string(), proj_ov);
        assert!(resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("mac-wechat-auto"),
            &ov
        ));
        assert!(!resolve_effective_role_sandbox_unrestricted_for_project(
            ConsoleAgentRole::Implicit,
            Some("other-project"),
            &ov
        ));
    }
}
