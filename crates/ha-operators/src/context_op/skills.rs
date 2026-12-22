// @chip:circuit-pure
use pipeline_runtime::operators::{cmp, logic};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillScopeKind {
    Workspace,
    Humanagent,
    Global,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SkillScopeWireRow {
    wire: &'static str,
    kind: SkillScopeKind,
}

// @table:decisions object=SkillScopeWire module=context_op
pub(crate) const SKILL_SCOPE_WIRE_TABLE: &[SkillScopeWireRow] = &[
    SkillScopeWireRow {
        wire: "workspace",
        kind: SkillScopeKind::Workspace,
    },
    SkillScopeWireRow {
        wire: "project_override",
        kind: SkillScopeKind::Workspace,
    },
    SkillScopeWireRow {
        wire: "humanagent",
        kind: SkillScopeKind::Humanagent,
    },
    SkillScopeWireRow {
        wire: "hot_override",
        kind: SkillScopeKind::Humanagent,
    },
    SkillScopeWireRow {
        wire: "global",
        kind: SkillScopeKind::Global,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillAdmissionDecision {
    AdmitRoutedPriority,
    AdmitStandard,
    Drop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillScopeAdmissionFacts {
    pub scope_kind: SkillScopeKind,
    pub has_routed_skills: bool,
    pub in_routed_skills: bool,
    pub filter_global_skills_by_routed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillScopeAdmissionRule {
    pub scope_kind: SkillScopeKind,
    pub has_routed_skills: Option<bool>,
    pub in_routed_skills: Option<bool>,
    pub filter_global_skills_by_routed: Option<bool>,
    pub decision: SkillAdmissionDecision,
}

// Mutually-exclusive total partition across all 4 * 2^3 = 32 combinations via appsdk_table_engine::find_rule:
// @table:decisions object=SkillScopeAdmission module=context_op
pub const SKILL_SCOPE_ADMISSION_TABLE: &[SkillScopeAdmissionRule] = &[
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Workspace,
        has_routed_skills: None,
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Workspace,
        has_routed_skills: None,
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        has_routed_skills: Some(true),
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        has_routed_skills: Some(false),
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        has_routed_skills: Some(true),
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: Some(true),
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: Some(false),
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        has_routed_skills: Some(false),
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Other,
        has_routed_skills: None,
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Other,
        has_routed_skills: None,
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
];

pub fn classify_skill_scope_kind(scope: &str) -> Result<SkillScopeKind, String> {
    let kind = appsdk_table_engine::find_rule(SKILL_SCOPE_WIRE_TABLE, |r| r.wire == scope)
        .map_err(|code| format!("SKILL_SCOPE_WIRE_TABLE conflict: {code}"))?
        .map_or(SkillScopeKind::Other, |r| r.kind);
    Ok(kind)
}

pub fn evaluate_skill_scope_admission(
    table: &[SkillScopeAdmissionRule],
    facts: SkillScopeAdmissionFacts,
) -> Result<SkillAdmissionDecision, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(table, |r| {
        r.scope_kind == facts.scope_kind
            && m(r.has_routed_skills, facts.has_routed_skills)
            && m(r.in_routed_skills, facts.in_routed_skills)
            && m(
                r.filter_global_skills_by_routed,
                facts.filter_global_skills_by_routed,
            )
    })
    .map_err(|code| format!("SKILL_SCOPE_ADMISSION_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("SKILL_SCOPE_ADMISSION_TABLE matched no rule for {facts:?}"))?;
    Ok(row.decision)
}

/// External host orchestration skills (Codex/DSH/Collab/AGY/Swarm) that are ignored when
/// HumanAgent's native internal subagent orchestration (`task.create` with `subagentRole`)
/// is available, so Implicit never shells out to external orchestrators.
pub fn is_external_orchestration_skill(name: &str) -> bool {
    let normalized = name.trim().to_ascii_lowercase();
    let known = logic::or(
        logic::or(
            logic::or(
                cmp::eq(normalized.as_str(), "codex-orchestrator"),
                cmp::eq(normalized.as_str(), "dsh-create"),
            ),
            logic::or(
                cmp::eq(normalized.as_str(), "collab"),
                cmp::eq(normalized.as_str(), "codex-communication-interface"),
            ),
        ),
        logic::or(
            logic::or(
                cmp::eq(normalized.as_str(), "agy"),
                cmp::eq(normalized.as_str(), "swarm_pane"),
            ),
            logic::or(
                cmp::eq(normalized.as_str(), "swarm_monitor"),
                cmp::eq(normalized.as_str(), "run-workflow"),
            ),
        ),
    );
    known
}
