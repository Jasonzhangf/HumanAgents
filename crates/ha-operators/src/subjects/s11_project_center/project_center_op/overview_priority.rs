// @chip:circuit-pure
use super::*;

// ---------------------------------------------------------------------------
// 4b. Overview Priority Tier Table (`OVERVIEW_PRIORITY_TIER_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewPriorityTier {
    Urgent,
    Running,
    Completed,
}

impl OverviewPriorityTier {
    pub const fn as_str(self) -> &'static str {
        const WIRES: &[&str] = &["urgent", "running", "completed"];
        WIRES[self as usize]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverviewPriorityTierFacts {
    pub needs_attention: bool,
    pub dead_upstream_blocked: bool,
    pub is_pending_review: bool,
    pub is_failed_unclosed: bool,
    pub is_completed: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct OverviewPriorityTierRule {
    pub needs_attention: Option<bool>,
    pub dead_upstream_blocked: Option<bool>,
    pub is_pending_review: Option<bool>,
    pub is_failed_unclosed: Option<bool>,
    pub is_completed: Option<bool>,
    pub tier: OverviewPriorityTier,
}

pub const OVERVIEW_PRIORITY_TIER_TABLE: &[OverviewPriorityTierRule] = &[
    OverviewPriorityTierRule {
        needs_attention: Some(true),
        dead_upstream_blocked: None,
        is_pending_review: None,
        is_failed_unclosed: None,
        is_completed: None,
        tier: OverviewPriorityTier::Urgent,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(true),
        is_pending_review: None,
        is_failed_unclosed: None,
        is_completed: None,
        tier: OverviewPriorityTier::Urgent,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(false),
        is_pending_review: Some(true),
        is_failed_unclosed: None,
        is_completed: None,
        tier: OverviewPriorityTier::Urgent,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(false),
        is_pending_review: Some(false),
        is_failed_unclosed: Some(true),
        is_completed: None,
        tier: OverviewPriorityTier::Urgent,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(false),
        is_pending_review: Some(false),
        is_failed_unclosed: Some(false),
        is_completed: Some(true),
        tier: OverviewPriorityTier::Completed,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(false),
        is_pending_review: Some(false),
        is_failed_unclosed: Some(false),
        is_completed: Some(false),
        tier: OverviewPriorityTier::Running,
    },
];

ha_types::impl_rule_match! {
    OverviewPriorityTierRule as OverviewPriorityTierFacts { opt: [needs_attention, dead_upstream_blocked, is_pending_review, is_failed_unclosed, is_completed]; }
}

pub fn evaluate_overview_priority_tier(
    facts: OverviewPriorityTierFacts,
) -> Result<OverviewPriorityTier, String> {
    ha_types::table_match::unique(OVERVIEW_PRIORITY_TIER_TABLE, &facts, "OVERVIEW_PRIORITY_TIER_TABLE", |r| r.tier)
}
