#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketHolderCandidateEligibilityRow {
    pub is_terminal: Option<bool>,
    pub has_active_parent_ticket: Option<bool>,
    pub is_bug_bound: Option<bool>,
    pub has_live_linked_task: Option<bool>,
    pub eligible: bool,
}

// @table:decisions object=TicketHolderCandidateEligibility module=s7_watchdog_repair_plan
pub const TICKET_HOLDER_CANDIDATE_ELIGIBILITY_TABLE: &[TicketHolderCandidateEligibilityRow] = &[
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(true),
        has_active_parent_ticket: None,
        is_bug_bound: None,
        has_live_linked_task: None,
        eligible: false,
    },
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(false),
        has_active_parent_ticket: Some(true),
        is_bug_bound: None,
        has_live_linked_task: None,
        eligible: false,
    },
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(false),
        has_active_parent_ticket: Some(false),
        is_bug_bound: Some(true),
        has_live_linked_task: None,
        eligible: false,
    },
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(false),
        has_active_parent_ticket: Some(false),
        is_bug_bound: Some(false),
        has_live_linked_task: Some(true),
        eligible: false,
    },
    TicketHolderCandidateEligibilityRow {
        is_terminal: Some(false),
        has_active_parent_ticket: Some(false),
        is_bug_bound: Some(false),
        has_live_linked_task: Some(false),
        eligible: true,
    },
];
