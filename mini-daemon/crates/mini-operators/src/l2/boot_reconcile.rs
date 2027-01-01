// @chip:circuit-pure
//! L2 boot reconciliation & cold archive/compaction policy circuit.

use appsdk_chip_compiler::compile_chips;
use mini_config::{BootTaskDisposition, BOOT_RECOVERY_FLAGS};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::{eq, ge},
    flag_lut::{decide_flag_row, FlagRow, FlagRowPolicy, Tagged},
    logic::{and, not, or},
    mux::mux2,
    range::revision_expired,
};

use crate::l0::{guard_is_poison_pill, guard_startup_storm, GuardPolicy, DEFAULT_GUARD_POLICY};

/// Cold policy bundle injected into `BootReconcileChip`.
#[derive(Debug, Clone, Copy)]
pub struct BootReconcilePolicy {
    pub guard: GuardPolicy,
    pub disposition_flags: &'static [FlagRow<BootTaskDisposition, 4>],
    pub auto_archive_after_days: u64,
    pub compaction_cadence_hours: u64,
}

pub const DEFAULT_BOOT_RECONCILE_POLICY: BootReconcilePolicy = BootReconcilePolicy {
    guard: DEFAULT_GUARD_POLICY,
    disposition_flags: BOOT_RECOVERY_FLAGS,
    auto_archive_after_days: 7,
    compaction_cadence_hours: 24,
};

/// Compact request wire for per-task boot reconciliation (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootReconcileRequest {
    pub is_terminal: bool,
    pub waiting_human: bool,
    pub crash_count: u32,
    pub retry_count: u32,
    pub recent_startup_crashes: u32,
    pub task_age_days: u64,
    pub hours_since_compaction: u64,
    pub current_epoch: u64,
    pub last_applied_epoch: u64,
}

const _: () = assert!(std::mem::size_of::<BootReconcileRequest>() <= 64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootReconcileStormWire {
    pub req: BootReconcileRequest,
    pub startup_storm: bool,
    pub exceeds_poison_threshold: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootReconcileDispositionWire {
    pub storm: BootReconcileStormWire,
    pub disposition: BootTaskDisposition,
    pub next_epoch: u64,
}

/// Final boot reconciliation & archive/compaction verdict (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootReconcileOutcome {
    pub disposition: BootTaskDisposition,
    pub startup_storm: bool,
    pub quarantine_poison_pill: bool,
    pub next_epoch: u64,
    pub should_archive: bool,
    pub should_compact: bool,
    pub stale_replay_ignored: bool,
}

const _: () = assert!(std::mem::size_of::<BootReconcileOutcome>() <= 64);

fn boot_eval_storm_and_poison(
    policy: &BootReconcilePolicy,
    req: BootReconcileRequest,
) -> Result<BootReconcileStormWire, String> {
    let startup_storm = guard_startup_storm(&policy.guard, req.recent_startup_crashes, false);
    let exceeds_poison_threshold =
        guard_is_poison_pill(&policy.guard, req.crash_count, req.retry_count);
    Ok(BootReconcileStormWire {
        req,
        startup_storm,
        exceeds_poison_threshold,
    })
}

fn boot_eval_disposition_and_lease(
    policy: &BootReconcilePolicy,
    storm: BootReconcileStormWire,
) -> Result<BootReconcileDispositionWire, String> {
    let flag_policy = FlagRowPolicy {
        rules: policy.disposition_flags,
    };
    let disposition = decide_flag_row(
        &flag_policy,
        Tagged {
            value: [
                storm.req.is_terminal,
                storm.exceeds_poison_threshold,
                storm.startup_storm,
                storm.req.waiting_human,
            ],
            payload: (),
        },
    )?
    .value;
    let keep_epoch = or(
        storm.req.is_terminal,
        eq(disposition, BootTaskDisposition::QuarantinePoisonPill),
    );
    let next_epoch = mux2(
        keep_epoch,
        storm.req.current_epoch,
        storm.req.current_epoch.saturating_add(1),
    );
    Ok(BootReconcileDispositionWire {
        storm,
        disposition,
        next_epoch,
    })
}

fn boot_plan_archive_and_compact(
    policy: &BootReconcilePolicy,
    wire: BootReconcileDispositionWire,
) -> Result<BootReconcileOutcome, String> {
    let req = wire.storm.req;
    let should_archive = and(
        req.is_terminal,
        ge(req.task_age_days, policy.auto_archive_after_days),
    );
    let should_compact = and(
        not(wire.storm.startup_storm),
        ge(req.hours_since_compaction, policy.compaction_cadence_hours),
    );
    let stale_replay_ignored = revision_expired(req.last_applied_epoch, req.current_epoch);
    let quarantine_poison_pill = eq(wire.disposition, BootTaskDisposition::QuarantinePoisonPill);
    Ok(BootReconcileOutcome {
        disposition: wire.disposition,
        startup_storm: wire.storm.startup_storm,
        quarantine_poison_pill,
        next_epoch: wire.next_epoch,
        should_archive,
        should_compact,
        stale_replay_ignored,
    })
}

/// Compiled L2 boot reconciliation & archive/compaction circuit (`BootReconcileChip`).
#[compile_chips(typed)]
pub fn boot_reconcile_chip(
) -> impl CompositeChip<BootReconcilePolicy, BootReconcileRequest, BootReconcileOutcome> {
    StaticChain::bind_chips(
        "BootReconcileChip",
        "boot_reconcile_request",
        "boot_reconcile_outcome",
        [
            Chip::new(
                "DetectStartupStormAndPoison",
                "boot_reconcile_request",
                "storm_checked_boot",
                Effect::Pure,
                boot_eval_storm_and_poison,
            ),
            Chip::new(
                "ReconcileBootLeaseDisposition",
                "storm_checked_boot",
                "disposed_boot_task",
                Effect::Pure,
                boot_eval_disposition_and_lease,
            ),
            Chip::new(
                "PlanArchiveAndCompaction",
                "disposed_boot_task",
                "boot_reconcile_outcome",
                Effect::Pure,
                boot_plan_archive_and_compact,
            ),
        ],
    )
}
