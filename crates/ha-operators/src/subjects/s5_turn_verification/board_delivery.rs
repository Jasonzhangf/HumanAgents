// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 4. S5BoardDeliveryResolutionChip:
//    ValidateBoardBatchIdentity -> AdjudicateBoardBatchOutcome
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardDeliveryKind {
    Single,
    MonitorBatch,
    CatchupBatch,
    NotBoardDelivery,
}

#[derive(Debug, Clone, Copy)]
struct BoardDeliveryKindRule {
    source_admitted: Option<bool>,
    prefix: Option<&'static str>,
    kind: BoardDeliveryKind,
}

// @table:decisions object=BoardDeliveryKind module=s5_turn_verification
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const BOARD_DELIVERY_KIND_TABLE: &[BoardDeliveryKindRule] = &[
    BoardDeliveryKindRule {
        source_admitted: Some(false),
        prefix: None,
        kind: BoardDeliveryKind::NotBoardDelivery,
    },
    BoardDeliveryKindRule {
        source_admitted: Some(true),
        prefix: Some("board"),
        kind: BoardDeliveryKind::Single,
    },
    BoardDeliveryKindRule {
        source_admitted: Some(true),
        prefix: Some("board-monitor"),
        kind: BoardDeliveryKind::MonitorBatch,
    },
    BoardDeliveryKindRule {
        source_admitted: Some(true),
        prefix: Some("swarm-board-catchup"),
        kind: BoardDeliveryKind::CatchupBatch,
    },
    BoardDeliveryKindRule {
        source_admitted: Some(true),
        prefix: Some("__other__"),
        kind: BoardDeliveryKind::NotBoardDelivery,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedBoardDelivery<'a> {
    Single {
        recipient: &'a str,
        root: &'a str,
        seq: u64,
    },
    Batch {
        kind: BoardDeliveryKind,
        recipient: &'a str,
        root: Option<&'a str>,
        through: u64,
    },
}

/// Pure table-driven classifier for structured Swarm Board `task.input` deliveries.
pub fn classify_board_delivery<'a>(
    source: Option<&'a str>,
    delivery_event_id: Option<&'a str>,
) -> Option<ParsedBoardDelivery<'a>> {
    let source_admitted = logic::or3(
        cmp::eq(source, Some("legacy_untagged")),
        cmp::eq(source, Some("comm_send")),
        cmp::eq(source, Some(SWARM_BOARD_INPUT)),
    );
    let event_id = delivery_event_id?;
    let (prefix, rest) = event_id.split_once(':')?;
    let known_prefix = logic::or3(
        cmp::eq(prefix, "board"),
        cmp::eq(prefix, "board-monitor"),
        cmp::eq(prefix, "swarm-board-catchup"),
    );
    let normalized_prefix = mux::mux2(known_prefix, prefix, "__other__");
    let rule = appsdk_table_engine::find_rule(BOARD_DELIVERY_KIND_TABLE, |r| {
        r.source_admitted.is_none_or(|v| v == source_admitted)
            && r.prefix.is_none_or(|p| p == normalized_prefix)
    })
    .expect("BOARD_DELIVERY_KIND_TABLE is mutually exclusive")
    .expect("BOARD_DELIVERY_KIND_TABLE is total");

    let single = cmp::eq(rule.kind, BoardDeliveryKind::Single)
        .then(|| {
            let (batch, recipient) = rest.rsplit_once(':')?;
            let (root, seq) = batch.rsplit_once(':')?;
            Some(ParsedBoardDelivery::Single {
                recipient,
                root,
                seq: seq.parse().ok()?,
            })
        })
        .flatten();
    let monitor = cmp::eq(rule.kind, BoardDeliveryKind::MonitorBatch)
        .then(|| {
            let (batch, recipient) = rest.rsplit_once(':')?;
            let (root, seq) = batch.rsplit_once(':')?;
            Some(ParsedBoardDelivery::Batch {
                kind: BoardDeliveryKind::MonitorBatch,
                recipient,
                root: Some(root),
                through: seq.parse().ok()?,
            })
        })
        .flatten();
    let catchup = cmp::eq(rule.kind, BoardDeliveryKind::CatchupBatch)
        .then(|| {
            let (recipient, seq) = rest.rsplit_once(':')?;
            Some(ParsedBoardDelivery::Batch {
                kind: BoardDeliveryKind::CatchupBatch,
                recipient,
                root: None,
                through: seq.parse().ok()?,
            })
        })
        .flatten();
    single.or(monitor).or(catchup)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LatestCursorRelation {
    NoPriorCursor,
    StrictlyBelowThrough,
    AtOrAboveThrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoardCursorSelection {
    FromZero,
    UseLatest,
    UseLatestStrictlyBelowThroughOrZero,
}

#[derive(Debug, Clone, Copy)]
struct BoardBatchCursorPolicyRule {
    relation: LatestCursorRelation,
    selection: BoardCursorSelection,
}

// @table:decisions object=BoardBatchCursorPolicy module=s5_turn_verification
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
const BOARD_BATCH_CURSOR_POLICY_TABLE: &[BoardBatchCursorPolicyRule] = &[
    BoardBatchCursorPolicyRule {
        relation: LatestCursorRelation::NoPriorCursor,
        selection: BoardCursorSelection::FromZero,
    },
    BoardBatchCursorPolicyRule {
        relation: LatestCursorRelation::StrictlyBelowThrough,
        selection: BoardCursorSelection::UseLatest,
    },
    BoardBatchCursorPolicyRule {
        relation: LatestCursorRelation::AtOrAboveThrough,
        selection: BoardCursorSelection::UseLatestStrictlyBelowThroughOrZero,
    },
];

/// Resolves the `since` Board cursor for BOTH `MonitorBatch` and `CatchupBatch` uniformly.
/// When a concurrent delivery already pushed `lastBoardSeq >= through`, rolls back to the
/// most recent prior cursor strictly `< through` (or `0`), preventing empty catch-up false failures.
pub fn resolve_board_batch_since_cursor(prior_cursors_rev: &[u64], through: u64) -> u64 {
    let latest = prior_cursors_rev.first().copied();
    let rel = mux::mux2(
        latest.is_none(),
        LatestCursorRelation::NoPriorCursor,
        mux::mux2(
            latest.is_some_and(|c| c < through),
            LatestCursorRelation::StrictlyBelowThrough,
            LatestCursorRelation::AtOrAboveThrough,
        ),
    );
    let rule =
        appsdk_table_engine::find_rule(BOARD_BATCH_CURSOR_POLICY_TABLE, |r| r.relation == rel)
            .expect("BOARD_BATCH_CURSOR_POLICY_TABLE is mutually exclusive")
            .expect("BOARD_BATCH_CURSOR_POLICY_TABLE is total");
    let use_latest = cmp::eq(rule.selection, BoardCursorSelection::UseLatest);
    let use_strictly_below = cmp::eq(
        rule.selection,
        BoardCursorSelection::UseLatestStrictlyBelowThroughOrZero,
    );
    let fallback_cursor = prior_cursors_rev
        .iter()
        .copied()
        .find(|&c| c < through)
        .unwrap_or(0);
    mux::mux2(
        use_latest,
        latest.unwrap_or(0),
        mux::mux2(use_strictly_below, fallback_cursor, 0),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardBatchOutcome {
    EmitBatch,
    SkipAlreadyDelivered,
    ErrorMissingHistory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardBatchOutcomeRule {
    pub batch_reaches_through: Option<bool>,
    pub through_already_seen: Option<bool>,
    pub outcome: BoardBatchOutcome,
}

// @table:decisions object=BoardBatchOutcome module=s5_turn_verification
// Mutually-exclusive total partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const BOARD_BATCH_OUTCOME_TABLE: &[BoardBatchOutcomeRule] = &[
    BoardBatchOutcomeRule {
        batch_reaches_through: Some(true),
        through_already_seen: None,
        outcome: BoardBatchOutcome::EmitBatch,
    },
    BoardBatchOutcomeRule {
        batch_reaches_through: Some(false),
        through_already_seen: Some(true),
        outcome: BoardBatchOutcome::SkipAlreadyDelivered,
    },
    BoardBatchOutcomeRule {
        batch_reaches_through: Some(false),
        through_already_seen: Some(false),
        outcome: BoardBatchOutcome::ErrorMissingHistory,
    },
];

/// Input to `evaluate_board_delivery_resolution`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardDeliveryResolutionRequest {
    pub task_id: String,
    pub delivery_task_id: String,
    pub batch_reaches_through: bool,
    pub through_already_seen: bool,
}

/// Table-driven Board delivery recipient check and batch outcome lookup (demoted from empty-cold-slot shell).
pub fn evaluate_board_delivery_resolution_with_table(
    table: &[BoardBatchOutcomeRule],
    req: &BoardDeliveryResolutionRequest,
) -> Result<BoardBatchOutcome, String> {
    let invalid_recipient = logic::or(
        req.task_id.trim().is_empty(),
        cmp::ne(req.delivery_task_id.as_str(), req.task_id.as_str()),
    );
    let Some(()) = logic::not(invalid_recipient).then_some(()) else {
        return Err("Board delivery recipient mismatch".to_string());
    };
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(table, |r| {
        m(r.batch_reaches_through, req.batch_reaches_through)
            && m(r.through_already_seen, req.through_already_seen)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "BOARD_BATCH_OUTCOME_TABLE missing rule".to_string())?;
    Ok(rule.outcome)
}

pub fn evaluate_board_delivery_resolution(
    req: &BoardDeliveryResolutionRequest,
) -> Result<BoardBatchOutcome, String> {
    evaluate_board_delivery_resolution_with_table(BOARD_BATCH_OUTCOME_TABLE, req)
}
