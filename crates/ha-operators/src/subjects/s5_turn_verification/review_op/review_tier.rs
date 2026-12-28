// @chip:circuit-pure

use ha_types::circuit_ops::{when, on_some};
use super::*;

pub(crate) fn normalize_review_path(path: &str) -> String {
    ha_types::normalize_review_path(path)
}

/// Match mode for a `REVIEW_SURFACE_PATH_PATTERN_TABLE` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewSurfacePathMatchKind {
    PathSubstring,
    ExactFileName,
    FileNameSuffix,
    ExcludedDocsFileName,
    AllowedDocsExtension,
}

// @table:decisions object=ReviewSurfacePathPattern module=review_op
pub const REVIEW_SURFACE_PATH_PATTERN_TABLE: &[(&'static str, ReviewSurfacePathMatchKind)] = &[
    ("crates/ha-operators/src/subjects/", ReviewSurfacePathMatchKind::PathSubstring),
    ("crates/ha-store/", ReviewSurfacePathMatchKind::PathSubstring),
    (".appsdk/", ReviewSurfacePathMatchKind::PathSubstring),
    ("scripts/chip-freeze-gate", ReviewSurfacePathMatchKind::PathSubstring),
    ("node_proxy", ReviewSurfacePathMatchKind::PathSubstring),
    ("cluster/", ReviewSurfacePathMatchKind::PathSubstring),
    ("ota", ReviewSurfacePathMatchKind::PathSubstring),
    ("security", ReviewSurfacePathMatchKind::PathSubstring),
    ("auth", ReviewSurfacePathMatchKind::PathSubstring),
    ("permission", ReviewSurfacePathMatchKind::PathSubstring),
    ("build.rs", ReviewSurfacePathMatchKind::ExactFileName),
    ("_table.rs", ReviewSurfacePathMatchKind::FileNameSuffix),
    ("cargo.toml", ReviewSurfacePathMatchKind::ExactFileName),
    ("cargo.lock", ReviewSurfacePathMatchKind::ExactFileName),
    ("cargo.toml", ReviewSurfacePathMatchKind::ExcludedDocsFileName),
    ("package.json", ReviewSurfacePathMatchKind::ExcludedDocsFileName),
    ("package-lock.json", ReviewSurfacePathMatchKind::ExcludedDocsFileName),
    ("md", ReviewSurfacePathMatchKind::AllowedDocsExtension),
    ("txt", ReviewSurfacePathMatchKind::AllowedDocsExtension),
    ("rst", ReviewSurfacePathMatchKind::AllowedDocsExtension),
    ("yaml", ReviewSurfacePathMatchKind::AllowedDocsExtension),
    ("yml", ReviewSurfacePathMatchKind::AllowedDocsExtension),
    ("css", ReviewSurfacePathMatchKind::AllowedDocsExtension),
    ("toml", ReviewSurfacePathMatchKind::AllowedDocsExtension),
    ("json", ReviewSurfacePathMatchKind::AllowedDocsExtension),
];

/// Returns `true` when `path` touches chips, declarative rule tables, persistence store,
/// security/permission boundaries, cross-machine/OTA protocols, or build/lock manifests.
pub fn path_is_high_risk_review_surface(path: &str) -> bool {
    let norm = normalize_review_path(path).to_ascii_lowercase();
    let Some(()) = (!(norm.is_empty())).then_some(()) else { return false; };
    let file_name = norm.rsplit('/').next().unwrap_or(norm.as_str());
    find_rule(REVIEW_SURFACE_PATH_PATTERN_TABLE, |rule| {
        (matches!(
            rule.1,
            ReviewSurfacePathMatchKind::PathSubstring
        ) && norm.contains(rule.0))
            || (matches!(
                rule.1,
                ReviewSurfacePathMatchKind::ExactFileName
            ) && file_name == rule.0)
            || (matches!(
                rule.1,
                ReviewSurfacePathMatchKind::FileNameSuffix
            ) && file_name.ends_with(rule.0))
    })
    .ok()
    .flatten()
    .is_some()
}

/// Returns `true` when `path` is a non-high-risk documentation or minor configuration file.
pub fn path_is_docs_or_minor_config(path: &str) -> bool {
    let Some(()) = (!(path_is_high_risk_review_surface(path))).then_some(()) else { return false; };
    let norm = normalize_review_path(path).to_ascii_lowercase();
    let Some(()) = (!(norm.is_empty())).then_some(()) else { return false; };
    let file_name = norm.rsplit('/').next().unwrap_or(norm.as_str());
    let Some(()) = (!(find_rule(REVIEW_SURFACE_PATH_PATTERN_TABLE, |rule| {
        rule.1 == ReviewSurfacePathMatchKind::ExcludedDocsFileName
            && file_name == rule.0
    })
    .expect("REVIEW_SURFACE_PATH_PATTERN_TABLE must be conflict free")
    .is_some())).then_some(()) else { return false; };
    let Some((_, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    find_rule(REVIEW_SURFACE_PATH_PATTERN_TABLE, |rule| {
        rule.1 == ReviewSurfacePathMatchKind::AllowedDocsExtension
            && ext == rule.0
    })
    .expect("REVIEW_SURFACE_PATH_PATTERN_TABLE must be conflict free")
    .is_some()
}

pub fn evaluate_review_tier(facts: ReviewTierFacts) -> Result<ReviewTier, String> {
    let m = |expected: Option<bool>, actual: bool| expected.is_none_or(|v| v == actual);
    let row = find_rule(REVIEW_TIER_POLICY_TABLE, |rule| {
        m(rule.touches_high_risk_surface, facts.touches_high_risk_surface)
            && m(rule.has_recorded_paths, facts.has_recorded_paths)
            && m(rule.is_docs_or_config_only, facts.is_docs_or_config_only)
            && m(rule.changed_file_count_le_3, facts.changed_file_count_le_3)
            && m(
                rule.has_mechanical_verification,
                facts.has_mechanical_verification,
            )
    })
    .map_err(|code| format!("REVIEW_TIER_POLICY_TABLE error ({code})"))?
    .ok_or_else(|| "REVIEW_TIER_POLICY_TABLE returned no matching rule".to_string())?;
    Ok(row.tier)
}

pub fn classify_review_tier_from_paths(
    paths: &[String],
    has_mechanical_verification: bool,
) -> Result<ReviewTier, String> {
    let mut unique = std::collections::BTreeSet::new();
    for p in paths {
        let norm = normalize_review_path(p);
        when(!norm.is_empty(), || { unique.insert(norm); });
    }
    let has_recorded_paths = !unique.is_empty();
    let touches_high_risk_surface = unique.iter().any(|p| path_is_high_risk_review_surface(p));
    let is_docs_or_config_only =
        has_recorded_paths && unique.iter().all(|p| path_is_docs_or_minor_config(p));
    let changed_file_count_le_3 = unique.len() <= ha_config::prompt_kernel_table::REVIEW_TIER_L0_MAX_FILES;
    evaluate_review_tier(ReviewTierFacts {
        has_recorded_paths,
        touches_high_risk_surface,
        is_docs_or_config_only,
        changed_file_count_le_3,
        has_mechanical_verification,
    })
}

/// Collects deduplicated changed file paths from `task` and non-reviewer `children`.
/// Prefers incrementally folded `snap.changed_files` and checkpoint `file_changes`; falls back
/// to `write_scope` only for snapshots that have no recorded `file_changes`.
pub fn collect_task_changed_paths_pure<'a, I>(task: &'a TaskSnapshot, children: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut push = |raw: &str| {
        let norm = normalize_review_path(raw);
        when(!norm.is_empty() && seen.insert(norm.clone()), || { out.push(norm); });
    };
    for snap in std::iter::once(task).chain(
        children
            .into_iter()
            .filter(|c| c.subagent_role != Some(SubagentRole::Reviewer)),
    ) {
        let mut snap_has_file_changes = false;
        for path in &snap.changed_files {
            let norm = normalize_review_path(path);
            when(!norm.is_empty(), || { snap_has_file_changes = true;
                push(&norm); });
        }
        for ckpt in snap.checkpoint.iter().chain(snap.checkpoints.iter()) {
            on_some(ckpt.compressed.as_ref(), |compressed| { for fc in &compressed.file_changes {
                    let norm = normalize_review_path(&fc.path);
                    when(!norm.is_empty(), || { snap_has_file_changes = true;
                        push(&norm); });
                } });
        }
        when(!snap_has_file_changes, || { for scope_path in &snap.write_scope {
                push(scope_path);
            } });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_tier_policy_distinguishes_l0_docs_and_small_edits_from_l1_multifile_and_l2_high_risk() {
        let s = |list: &[&str]| list.iter().map(|p| (*p).to_string()).collect::<Vec<_>>();
        // Empty paths -> L1ConsolidatedRoot
        assert_eq!(
            classify_review_tier_from_paths(&[], true).unwrap(),
            ReviewTier::L1ConsolidatedRoot
        );
        // <= 3 non-high-risk code files -> L0MechanicalExempt
        assert_eq!(
            classify_review_tier_from_paths(&s(&["app/a.rs", "app/b.rs", "app/c.rs"]), true)
                .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        // 4+ non-high-risk code files -> L1ConsolidatedRoot (final pre-delivery Reviewer)
        assert_eq!(
            classify_review_tier_from_paths(
                &s(&["app/a.rs", "app/b.rs", "app/c.rs", "app/d.rs"]),
                true
            )
            .unwrap(),
            ReviewTier::L1ConsolidatedRoot
        );
        // 4+ docs-only files -> L0MechanicalExempt
        assert_eq!(
            classify_review_tier_from_paths(
                &s(&["docs/a.md", "docs/b.md", "docs/c.md", "docs/d.md"]),
                true
            )
            .unwrap(),
            ReviewTier::L0MechanicalExempt
        );
        // Any high-risk surface -> L2MandatoryFull
        assert_eq!(
            classify_review_tier_from_paths(&s(&["crates/ha-store/src/journal.rs"]), true)
                .unwrap(),
            ReviewTier::L2MandatoryFull
        );
    }
}
