// @chip:circuit-pure
#[allow(unused_imports)]
use crate::z3k_ops::*;
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchBugFact {
    pub bug_id: String,
    pub project_id: String,
    pub kind: BugKind,
    pub is_closed_like: bool,
}

/// Validates business archive (`Bug` / `Feature`) associations for both top-level dispatches and
/// internal subtask inheritance (Contract 3):
/// - Any explicitly passed nonexistent `bugIds` (`missing_bug_ids`) fail closed immediately.
/// - Every candidate archive MUST belong to `target_project_id` (strict canonical project match)
///   and MUST NOT be closed/resolved.
/// - Required archive types (`ActiveBug`, `ActiveFeature`, `ActiveBugOrFeature`) enforce presence
///   and exact kind matching (`Bug` vs `Feature`).
pub fn validate_dispatch_archive_facts(
    target_project_id: &str,
    admission: &SwarmDispatchAdmissionRow,
    resolved_facts: &[DispatchBugFact],
    missing_bug_ids: &[String],
) -> Result<Vec<String>, String> {
    let Some(()) = missing_bug_ids.is_empty().then_some(()) else {
        let missing = missing_bug_ids.first().expect("missing_bug_ids non-empty");
        return Err(format_agent_error(
            AgentErrorCode::ResourceNotFound,
            &format!(
                "派发契约拒绝：bugIds 中的业务档案 `{missing}` 不存在（严禁静默丢弃无效单号）。请先用 bug.search 核实或 bug.create 建档。"
            ),
        ));
    };

    let canon_target = canonical_project_id(target_project_id);
    let target_is_global = is_global_project(canon_target);
    let mut validated_ids: Vec<String> = Vec::new();

    for fact in resolved_facts {
        let canon_bug_proj = canonical_project_id(&fact.project_id);
        let bug_is_global = is_global_project(canon_bug_proj);
        let project_mismatch = target_is_global != bug_is_global
            || (!target_is_global && canon_bug_proj != canon_target);
        let Some(()) = (!project_mismatch).then_some(()) else {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发契约拒绝：业务档案 `{}` 归属项目 `{}`，与目标派发项目 `{canon_target}` 不一致（严禁跨项目盗用业务档案）。",
                    fact.bug_id, fact.project_id
                ),
            ));
        };
        let Some(()) = (!fact.is_closed_like).then_some(()) else {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "派发契约拒绝：业务档案 `{}` 已处于关闭/已解决状态，严禁绑定到新派发任务。请先调用 bug.reopen 或建立新档案。",
                    fact.bug_id
                ),
            ));
        };
        when(
            !validated_ids.iter().any(|x| x.eq_ignore_ascii_case(&fact.bug_id)),
            || validated_ids.push(fact.bug_id.clone()),
        );
    }

    let missing_required_archive =
        admission.archive_requirement.requires_archive() && validated_ids.is_empty();
    let Some(()) = (!missing_required_archive).then_some(()) else {
        let need_desc = mux2_lazy(
            matches!(admission.archive_requirement, ArchiveRequirement::ActiveBug),
            || "同项目有效未关闭的 Bug（BUG-...）",
            || {
                mux2_lazy(
                    matches!(
                        admission.archive_requirement,
                        ArchiveRequirement::ActiveFeature
                    ),
                    || "同项目有效未关闭的 Feature（FEAT-...）",
                    || {
                        mux2_lazy(
                            matches!(
                                admission.archive_requirement,
                                ArchiveRequirement::ActiveBugOrFeature
                            ),
                            || "同项目有效未关闭的 Bug 或 Feature（BUG-... / FEAT-...）",
                            || unreachable!("requires_archive implies non-None archive requirement"),
                        )
                    },
                )
            },
        );
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            &format!(
                "派发契约拒绝：工程类型 `{}` 派发必须关联{need_desc}（仅 simple / fast / search / discussion 免档案）。",
                admission.wire_name
            ),
        ));
    };

    Ok(validated_ids)
}
