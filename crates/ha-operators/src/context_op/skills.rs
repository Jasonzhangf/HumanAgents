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
    pub disable_model_invocation: bool,
    pub has_routed_skills: bool,
    pub in_routed_skills: bool,
    pub filter_global_skills_by_routed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillScopeAdmissionRule {
    pub scope_kind: SkillScopeKind,
    pub disable_model_invocation: Option<bool>,
    pub has_routed_skills: Option<bool>,
    pub in_routed_skills: Option<bool>,
    pub filter_global_skills_by_routed: Option<bool>,
    pub decision: SkillAdmissionDecision,
}

// Mutually-exclusive total partition across all 4 * 2^4 = 64 combinations via appsdk_table_engine::find_rule:
// @table:decisions object=SkillScopeAdmission module=context_op
pub const SKILL_SCOPE_ADMISSION_TABLE: &[SkillScopeAdmissionRule] = &[
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Workspace,
        disable_model_invocation: Some(true),
        has_routed_skills: None,
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        disable_model_invocation: Some(true),
        has_routed_skills: None,
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        disable_model_invocation: Some(true),
        has_routed_skills: None,
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Other,
        disable_model_invocation: Some(true),
        has_routed_skills: None,
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Workspace,
        disable_model_invocation: Some(false),
        has_routed_skills: None,
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Workspace,
        disable_model_invocation: Some(false),
        has_routed_skills: None,
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        disable_model_invocation: Some(false),
        has_routed_skills: Some(true),
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        disable_model_invocation: Some(false),
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Humanagent,
        disable_model_invocation: Some(false),
        has_routed_skills: Some(false),
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        disable_model_invocation: Some(false),
        has_routed_skills: Some(true),
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        disable_model_invocation: Some(false),
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: Some(true),
        decision: SkillAdmissionDecision::Drop,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        disable_model_invocation: Some(false),
        has_routed_skills: Some(true),
        in_routed_skills: Some(false),
        filter_global_skills_by_routed: Some(false),
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Global,
        disable_model_invocation: Some(false),
        has_routed_skills: Some(false),
        in_routed_skills: None,
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitStandard,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Other,
        disable_model_invocation: Some(false),
        has_routed_skills: None,
        in_routed_skills: Some(true),
        filter_global_skills_by_routed: None,
        decision: SkillAdmissionDecision::AdmitRoutedPriority,
    },
    SkillScopeAdmissionRule {
        scope_kind: SkillScopeKind::Other,
        disable_model_invocation: Some(false),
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
            && m(r.disable_model_invocation, facts.disable_model_invocation)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFrontmatterMeta {
    pub description: String,
    pub disable_model_invocation: bool,
    pub user_invocable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkillFrontmatterBoolField {
    DisableModelInvocation,
    AllowImplicitInvocation,
    UserInvocable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SkillFrontmatterBoolKeyRow {
    key: &'static str,
    field: SkillFrontmatterBoolField,
}

// @table:decisions object=SkillFrontmatterBoolKey module=context_op
const SKILL_FRONTMATTER_BOOL_KEY_TABLE: &[SkillFrontmatterBoolKeyRow] = &[
    SkillFrontmatterBoolKeyRow { key: "disable-model-invocation", field: SkillFrontmatterBoolField::DisableModelInvocation },
    SkillFrontmatterBoolKeyRow { key: "disable_model_invocation", field: SkillFrontmatterBoolField::DisableModelInvocation },
    SkillFrontmatterBoolKeyRow { key: "user-triggered-only", field: SkillFrontmatterBoolField::DisableModelInvocation },
    SkillFrontmatterBoolKeyRow { key: "user_triggered_only", field: SkillFrontmatterBoolField::DisableModelInvocation },
    SkillFrontmatterBoolKeyRow { key: "allow-implicit-invocation", field: SkillFrontmatterBoolField::AllowImplicitInvocation },
    SkillFrontmatterBoolKeyRow { key: "allow_implicit_invocation", field: SkillFrontmatterBoolField::AllowImplicitInvocation },
    SkillFrontmatterBoolKeyRow { key: "user-invocable", field: SkillFrontmatterBoolField::UserInvocable },
    SkillFrontmatterBoolKeyRow { key: "user_invocable", field: SkillFrontmatterBoolField::UserInvocable },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FrontmatterBoolLiteralRow {
    raw: &'static str,
    value: bool,
}

// @table:decisions object=FrontmatterBoolLiteral module=context_op
const FRONTMATTER_BOOL_LITERAL_TABLE: &[FrontmatterBoolLiteralRow] = &[
    FrontmatterBoolLiteralRow { raw: "true", value: true },
    FrontmatterBoolLiteralRow { raw: "false", value: false },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BuiltinSlashCommandNameRow {
    name: &'static str,
}

// @table:decisions object=BuiltinSlashCommandName module=context_op
const BUILTIN_SLASH_COMMAND_NAME_TABLE: &[BuiltinSlashCommandNameRow] = &[
    BuiltinSlashCommandNameRow { name: "new" },
    BuiltinSlashCommandNameRow { name: "clear" },
    BuiltinSlashCommandNameRow { name: "compact" },
    BuiltinSlashCommandNameRow { name: "side" },
];

fn parse_frontmatter_bool(raw: &str) -> Option<bool> {
    let norm = raw.trim().trim_matches('"').trim_matches('\'').to_ascii_lowercase();
    appsdk_table_engine::find_rule(FRONTMATTER_BOOL_LITERAL_TABLE, |r| r.raw == norm)
        .ok()
        .flatten()
        .map(|r| r.value)
}

fn frontmatter_lines(raw: &str) -> Vec<&str> {
    let mut lines = raw.lines();
    let starts_with_fence = lines
        .next()
        .is_some_and(|first| cmp::eq(first.trim_start_matches('\u{feff}').trim(), "---"));
    let body_after_open: Vec<&str> = lines.collect();
    let close_idx = body_after_open.iter().position(|l| cmp::eq(l.trim(), "---"));
    starts_with_fence
        .then_some(close_idx)
        .flatten()
        .map(|idx| body_after_open[..idx].to_vec())
        .unwrap_or_else(|| raw.lines().take(32).collect())
}

pub fn parse_skill_frontmatter_metadata(raw: &str) -> SkillFrontmatterMeta {
    let init = SkillFrontmatterMeta {
        description: String::new(),
        disable_model_invocation: false,
        user_invocable: true,
    };
    frontmatter_lines(raw).into_iter().fold(init, |mut acc, line| {
        let trimmed = line.trim();
        let parsed = trimmed.split_once(':');
        let updated = parsed.map(|(k, v)| {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            let is_desc = cmp::eq(key.as_str(), "description") && acc.description.is_empty();
            acc.description = is_desc
                .then(|| val.trim_matches('"').trim_matches('\'').to_string())
                .unwrap_or_else(|| acc.description.clone());
            let flag_rule = appsdk_table_engine::find_rule(SKILL_FRONTMATTER_BOOL_KEY_TABLE, |r| r.key == key)
                .ok()
                .flatten();
            let bool_val = parse_frontmatter_bool(val);
            flag_rule.zip(bool_val).iter().for_each(|(rule, b)| {
                acc.disable_model_invocation = logic::or(
                    logic::and(cmp::eq(rule.field, SkillFrontmatterBoolField::DisableModelInvocation), *b),
                    logic::or(
                        logic::and(cmp::eq(rule.field, SkillFrontmatterBoolField::AllowImplicitInvocation), logic::not(*b)),
                        logic::and(cmp::eq(rule.field, SkillFrontmatterBoolField::UserInvocable), acc.disable_model_invocation),
                    ),
                );
                acc.user_invocable = logic::or(
                    logic::and(cmp::eq(rule.field, SkillFrontmatterBoolField::UserInvocable), *b),
                    logic::and(cmp::ne(rule.field, SkillFrontmatterBoolField::UserInvocable), acc.user_invocable),
                );
            });
            acc.clone()
        });
        updated.unwrap_or(acc)
    })
}

fn normalize_skill_trigger_token(token: &str) -> Option<String> {
    let trimmed = token.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | '`'));
    let after_prefix = trimmed
        .strip_prefix('/')
        .or_else(|| trimmed.strip_prefix('$'))?;
    let cleaned = after_prefix.trim_end_matches(|c: char| {
        matches!(c, ',' | '.' | ':' | ';' | '!' | '?' | '，' | '。' | '：' | '；' | '！' | '？' | '、')
    });
    let valid = logic::and(
        logic::not(cleaned.is_empty()),
        logic::not(cleaned.contains('/')),
    );
    let lower = cleaned.to_ascii_lowercase();
    let is_builtin = appsdk_table_engine::find_rule(BUILTIN_SLASH_COMMAND_NAME_TABLE, |r| r.name == lower)
        .ok()
        .flatten()
        .is_some();
    logic::and(valid, logic::not(is_builtin)).then_some(lower)
}

pub fn extract_user_triggered_skills<'a>(
    all_skills: &'a [super::SkillSummaryItem],
    user_texts: &[&str],
) -> Vec<&'a super::SkillSummaryItem> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    user_texts
        .iter()
        .flat_map(|text| text.split_whitespace())
        .filter_map(normalize_skill_trigger_token)
        .filter_map(|slug| {
            all_skills.iter().find(|s| {
                logic::and(
                    s.user_invocable,
                    cmp::eq(s.name.to_ascii_lowercase().as_str(), slug.as_str()),
                )
            })
        })
        .filter(|s| seen.insert(s.name.to_ascii_lowercase()))
        .collect()
}

pub fn format_user_triggered_skills_block(
    entries: &[(&super::SkillSummaryItem, &str)],
) -> Option<String> {
    logic::not(entries.is_empty()).then(|| {
        let sections: Vec<String> = entries
            .iter()
            .map(|(skill, body)| {
                format!(
                    "<skill name=\"{}\" scope=\"{}\" path=\"{}\">\n{}\n</skill>",
                    skill.name,
                    skill.scope,
                    skill.path,
                    body.trim()
                )
            })
            .collect();
        format!(
            "<user-triggered-skills>\n{}\n</user-triggered-skills>",
            sections.join("\n\n")
        )
    })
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
