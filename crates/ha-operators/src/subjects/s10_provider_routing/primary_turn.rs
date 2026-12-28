#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimaryTurnEntryRequest {
    pub primary_resolved_ok: bool,
    pub is_design_pinned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryTurnEntryAction {
    /// Always enter the turn on the primary provider; transient failover is ephemeral
    /// and must never skip or forget primary on subsequent turns or restarts.
    UseResolvedPrimary,
    FallbackOnPrimaryUnavailable,
    FailDesignPinnedUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimaryTurnEntryRule {
    pub primary_resolved_ok: bool,
    pub is_design_pinned: Option<bool>,
    pub action: PrimaryTurnEntryAction,
}

// @table:decisions object=PrimaryTurnEntryPolicy module=s10_provider_routing
pub const PRIMARY_TURN_ENTRY_POLICY_TABLE: &[PrimaryTurnEntryRule] = &[
    PrimaryTurnEntryRule {
        primary_resolved_ok: true,
        is_design_pinned: None,
        action: PrimaryTurnEntryAction::UseResolvedPrimary,
    },
    PrimaryTurnEntryRule {
        primary_resolved_ok: false,
        is_design_pinned: Some(false),
        action: PrimaryTurnEntryAction::FallbackOnPrimaryUnavailable,
    },
    PrimaryTurnEntryRule {
        primary_resolved_ok: false,
        is_design_pinned: Some(true),
        action: PrimaryTurnEntryAction::FailDesignPinnedUnavailable,
    },
];

ha_types::impl_rule_match! {
    PrimaryTurnEntryRule as PrimaryTurnEntryRequest {
        opt: [is_design_pinned];
        eq: [primary_resolved_ok];
    }
}

/// Table-driven primary-first turn entry policy lookup (demoted from single-lookup empty-cold-slot shell).
pub fn evaluate_primary_turn_entry_with_table(
    table: &[PrimaryTurnEntryRule],
    facts: PrimaryTurnEntryRequest,
) -> Result<PrimaryTurnEntryAction, String> {
    ha_types::table_match::unique(table, &facts, "PRIMARY_TURN_ENTRY_POLICY_TABLE", |r| r.action)
}

pub fn evaluate_primary_turn_entry_policy(
    req: PrimaryTurnEntryRequest,
) -> Result<PrimaryTurnEntryAction, String> {
    evaluate_primary_turn_entry_with_table(PRIMARY_TURN_ENTRY_POLICY_TABLE, req)
}
