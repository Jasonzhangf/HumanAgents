// @chip:circuit-pure
//! L1 recovery composite sub-circuit:
//! `lease_epoch_cas` -> `poison_pill_guard` -> `boot_recovery_plan`.

use appsdk_chip_compiler::compile_chips;
use mini_config::{BootTaskDisposition, BOOT_RECOVERY_FLAGS};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{
    cmp::eq,
    flag_lut::{decide_flag_row, FlagRow, FlagRowPolicy, Tagged},
    mux::{mux2, require},
};

use crate::l0::{guard_is_poison_pill, GuardPolicy, DEFAULT_GUARD_POLICY};

/// Cold policy bundle injected into `RecoverySubChip`.
#[derive(Debug, Clone, Copy)]
pub struct RecoveryPolicy {
    pub guard: GuardPolicy,
    pub disposition_flags: &'static [FlagRow<BootTaskDisposition, 4>],
    pub require_lease_cas_match: bool,
}

pub const DEFAULT_RECOVERY_POLICY: RecoveryPolicy = RecoveryPolicy {
    guard: DEFAULT_GUARD_POLICY,
    disposition_flags: BOOT_RECOVERY_FLAGS,
    require_lease_cas_match: true,
};

/// Compact request wire for `RecoverySubChip` (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryRequest {
    pub expected_epoch: u64,
    pub actual_epoch: u64,
    pub crash_count: u32,
    pub retry_count: u32,
    pub is_terminal: bool,
    pub startup_storm: bool,
    pub waiting_human: bool,
    pub is_poison_pill: bool,
}

const _: () = assert!(std::mem::size_of::<RecoveryRequest>() <= 64);

/// Compact recovery outcome (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryOutcome {
    pub next_epoch: u64,
    pub cas_matched: bool,
    pub is_poison_pill: bool,
    pub disposition: BootTaskDisposition,
    pub should_quarantine: bool,
}

const _: () = assert!(std::mem::size_of::<RecoveryOutcome>() <= 64);

fn recovery_check_lease_cas(
    policy: &RecoveryPolicy,
    req: RecoveryRequest,
) -> Result<RecoveryRequest, String> {
    let cas_ok = eq(req.expected_epoch, req.actual_epoch);
    let gate_ok = !policy.require_lease_cas_match || cas_ok;
    require(gate_ok, "LEASE_EPOCH_CAS_CONFLICT").map_err(str::to_string)?;
    Ok(req)
}

fn recovery_eval_poison_pill(
    policy: &RecoveryPolicy,
    mut req: RecoveryRequest,
) -> Result<RecoveryRequest, String> {
    req.is_poison_pill = guard_is_poison_pill(&policy.guard, req.crash_count, req.retry_count);
    Ok(req)
}

fn recovery_plan_disposition(
    policy: &RecoveryPolicy,
    req: RecoveryRequest,
) -> Result<RecoveryOutcome, String> {
    let flag_policy = FlagRowPolicy {
        rules: policy.disposition_flags,
    };
    let disposition = decide_flag_row(
        &flag_policy,
        Tagged {
            value: [
                req.is_terminal,
                req.is_poison_pill,
                req.startup_storm,
                req.waiting_human,
            ],
            payload: (),
        },
    )?
    .value;
    let should_quarantine = eq(disposition, BootTaskDisposition::QuarantinePoisonPill);
    let next_epoch = mux2(
        req.is_terminal,
        req.actual_epoch,
        req.actual_epoch.saturating_add(1),
    );
    Ok(RecoveryOutcome {
        next_epoch,
        cas_matched: eq(req.expected_epoch, req.actual_epoch),
        is_poison_pill: req.is_poison_pill,
        disposition,
        should_quarantine,
    })
}

/// Compiled L1 recovery sub-circuit (`RecoverySubChip`).
#[compile_chips(typed)]
pub fn recovery_sub_chip() -> impl CompositeChip<RecoveryPolicy, RecoveryRequest, RecoveryOutcome> {
    StaticChain::bind_chips(
        "RecoverySubChip",
        "recovery_request",
        "recovery_outcome",
        [
            Chip::new(
                "VerifyLeaseEpochCas",
                "recovery_request",
                "cas_verified_recovery",
                Effect::Pure,
                recovery_check_lease_cas,
            ),
            Chip::new(
                "DetectPoisonPill",
                "cas_verified_recovery",
                "poison_checked_recovery",
                Effect::Pure,
                recovery_eval_poison_pill,
            ),
            Chip::new(
                "PlanBootDisposition",
                "poison_checked_recovery",
                "recovery_outcome",
                Effect::Pure,
                recovery_plan_disposition,
            ),
        ],
    )
}
