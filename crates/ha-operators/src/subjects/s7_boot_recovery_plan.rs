// @chip:circuit-pure
//! S7 Boot Recovery Planner (`S7_BOOT_RECOVERY_PLAN`):
//! pure `#[appsdk_chip_compiler::compile_chips(typed)]` circuit wrapping the deterministic
//! boot recovery decision operator `resolve_boot_recovery_plan`.

use crate::fsm::boot_fsm_op::{resolve_boot_recovery_plan_with_paused_tasks, BootRecoveryPlan};
use appsdk_chip_compiler::compile_chips;
use ha_types::{TaskSnapshot, TicketRecord};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::mux;
use std::collections::HashSet;

pub struct BootRecoveryContext<'a> {
    pub tasks: &'a [TaskSnapshot],
    pub tickets: &'a [TicketRecord],
    pub shared_main_with_unfinished_turn: &'a HashSet<String>,
    pub pending_timer_task_ids: &'a HashSet<String>,
    pub paused_projects: &'a HashSet<String>,
    pub paused_agents: &'a HashSet<String>,
    pub paused_task_ids: &'a HashSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootRecoveryPlanRequest {
    pub recovery_enabled: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ValidatedBootRecoveryRequest {
    pub recovery_enabled: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AdmittedBootRecoveryPlan(pub Option<Box<BootRecoveryPlan>>);

fn validate_boot_recovery_request(
    _ctx: &BootRecoveryContext<'_>,
    req: BootRecoveryPlanRequest,
) -> Result<ValidatedBootRecoveryRequest, String> {
    Ok(ValidatedBootRecoveryRequest {
        recovery_enabled: req.recovery_enabled,
    })
}

fn plan_boot_recovery(
    ctx: &BootRecoveryContext<'_>,
    validated: ValidatedBootRecoveryRequest,
) -> Result<AdmittedBootRecoveryPlan, String> {
    let plan = mux::mux2_lazy(
        validated.recovery_enabled,
        ctx,
        |ctx| {
            Some(Box::new(resolve_boot_recovery_plan_with_paused_tasks(
                ctx.tasks,
                ctx.tickets,
                ctx.shared_main_with_unfinished_turn,
                ctx.pending_timer_task_ids,
                ctx.paused_projects,
                ctx.paused_agents,
                ctx.paused_task_ids,
            )))
        },
        |_| None,
    );
    Ok(AdmittedBootRecoveryPlan(plan))
}

/// Compile-time wired S7 boot recovery planning chip.
#[compile_chips(typed)]
pub fn s7_boot_recovery_plan<'a>(
) -> impl CompositeChip<BootRecoveryContext<'a>, BootRecoveryPlanRequest, AdmittedBootRecoveryPlan> + 'a
{
    StaticChain::bind_chips(
        "S7BootRecoveryPlan",
        "boot_recovery_plan_request",
        "admitted_boot_recovery_plan",
        [
            Chip::new(
                "ValidateBootRecoveryRequest",
                "boot_recovery_plan_request",
                "validated_boot_recovery_request",
                Effect::Pure,
                validate_boot_recovery_request,
            ),
            Chip::new(
                "PlanBootRecovery",
                "validated_boot_recovery_request",
                "admitted_boot_recovery_plan",
                Effect::Pure,
                plan_boot_recovery,
            ),
        ],
    )
}
