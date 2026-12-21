// @chip:circuit-pure
//! S5 Task-Path Review Tier circuit (`S5TaskPathReviewTierPlan`).
//!
//! Extracted from `crates/ha-runtime/src/review_gate.rs::compute_task_review_tier_in_state`:
//! walks non-reviewer descendants, folds changed paths + verification verdicts, then reuses
//! `S5ReviewTierPlan` to decide the review tier.

use super::{ReviewTierPlanDecision, ReviewTierPlanRequest, ReviewTierPlanMode, ReviewTierDelegationFacts, S5ReviewTierPlanPolicyTable, s5_review_tier_plan};
use crate::review_op::{
    collect_task_changed_paths_pure, path_is_docs_or_minor_config, path_is_high_risk_review_surface,
    ReviewTier,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{SubagentRole, TaskSnapshot};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic};
use std::collections::{HashMap, HashSet, VecDeque};

/// Borrowed task + children adjacency facts for task-path review tier planning.
#[derive(Debug, Clone, Copy)]
pub struct TaskPathReviewTierRequest<'a> {
    pub task: &'a TaskSnapshot,
    pub children_by_parent: &'a HashMap<&'a str, Vec<&'a TaskSnapshot>>,
}

/// Intermediate collected facts before tier adjudication.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskPathReviewTierFacts {
    pub changed_paths: Vec<String>,
    pub has_pass: bool,
    pub has_fail: bool,
}

fn collect_task_path_review_facts<'a>(
    _policy: &S5ReviewTierPlanPolicyTable,
    req: TaskPathReviewTierRequest<'a>,
) -> Result<TaskPathReviewTierFacts, String> {
    let task = req.task;
    let mut descendants: Vec<&TaskSnapshot> = Vec::new();
    let mut visited: HashSet<&str> = HashSet::from([task.task_id.as_str()]);
    let mut queue: VecDeque<&str> = VecDeque::from([task.task_id.as_str()]);
    while let Some(cur) = queue.pop_front() {
        let accepted = req
            .children_by_parent
            .get(cur)
            .into_iter()
            .flatten()
            .copied()
            .filter(|kid| logic::not(kid.archived))
            .filter(|kid| cmp::ne(kid.subagent_role, Some(SubagentRole::Reviewer)))
            .filter(|kid| visited.insert(kid.task_id.as_str()));
        for kid in accepted {
            descendants.push(kid);
            queue.push_back(kid.task_id.as_str());
        }
    }
    let changed_paths = collect_task_changed_paths_pure(task, descendants.iter().copied());
    let mut has_pass = false;
    let mut has_fail = false;
    for snap in std::iter::once(task).chain(descendants) {
        let pass = snap
            .latest_verification
            .as_ref()
            .is_some_and(|(ok, _)| *ok);
        let fail = snap
            .latest_verification
            .as_ref()
            .is_some_and(|(ok, _)| logic::not(*ok));
        has_pass = logic::or(has_pass, pass);
        has_fail = logic::or(has_fail, fail);
    }
    Ok(TaskPathReviewTierFacts {
        changed_paths,
        has_pass,
        has_fail,
    })
}

fn decide_task_path_review_tier(
    policy: &S5ReviewTierPlanPolicyTable,
    facts: TaskPathReviewTierFacts,
) -> Result<ReviewTierPlanDecision, String> {
    let request = ReviewTierPlanRequest {
        mode: ReviewTierPlanMode::TaskPaths,
        has_recorded_paths: !facts.changed_paths.is_empty(),
        touches_high_risk_surface: facts
            .changed_paths
            .iter()
            .any(|p| path_is_high_risk_review_surface(p)),
        is_docs_or_config_only: !facts.changed_paths.is_empty()
            && facts
                .changed_paths
                .iter()
                .all(|p| path_is_docs_or_minor_config(p)),
        changed_file_count_le_3: facts.changed_paths.len()
            <= ha_config::prompt_kernel_table::REVIEW_TIER_L0_MAX_FILES,
        has_mechanical_verification: facts.has_pass && !facts.has_fail,
        precomputed_tier: ReviewTier::L1ConsolidatedRoot,
        delegation: ReviewTierDelegationFacts::default(),
    };
    s5_review_tier_plan().run(policy, request)
}

#[compile_chips(typed)]
pub fn s5_task_path_review_tier_plan<'a>() -> impl CompositeChip<S5ReviewTierPlanPolicyTable, TaskPathReviewTierRequest<'a>, ReviewTierPlanDecision> {
    StaticChain::bind_chips(
        "S5TaskPathReviewTierPlan",
        "task_path_review_tier_request",
        "task_path_review_tier_decision",
        [
            Chip::new(
                "CollectTaskPathReviewFacts",
                "task_path_review_tier_request",
                "task_path_review_tier_facts",
                Effect::Pure,
                collect_task_path_review_facts,
            ),
            Chip::new(
                "DecideTaskPathReviewTier",
                "task_path_review_tier_facts",
                "task_path_review_tier_decision",
                Effect::Pure,
                decide_task_path_review_tier,
            ),
        ],
    )
}
