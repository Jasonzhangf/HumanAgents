// @chip:circuit-pure
//! L1 admission composite sub-circuit: `scope_identity` -> `permission_gate` -> `fsm_transition`.

use appsdk_chip_compiler::compile_chips;
use mini_config::{TaskAction, TaskEvent, TaskStatus};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::fsm::TransitionOut;

use crate::l0::{
    fsm_reduce_step, perm_authorize_matrix, perm_check_host_safety, perm_check_special_gates,
    scope_check_boundary, FsmPolicy, PermissionPolicy, PermissionWire, ScopePolicy, ScopeWire,
    DEFAULT_PERMISSION_POLICY, DEFAULT_SCOPE_POLICY, TASK_FSM_POLICY,
};

/// Cold policy bundle injected into `AdmissionSubChip`.
#[derive(Debug, Clone, Copy)]
pub struct AdmissionPolicy {
    pub scope: ScopePolicy,
    pub permission: PermissionPolicy,
    pub task_fsm: FsmPolicy<TaskStatus, TaskEvent, TaskAction>,
}

pub const DEFAULT_ADMISSION_POLICY: AdmissionPolicy = AdmissionPolicy {
    scope: DEFAULT_SCOPE_POLICY,
    permission: DEFAULT_PERMISSION_POLICY,
    task_fsm: TASK_FSM_POLICY,
};

/// Compact request wire for `AdmissionSubChip` (`<= 128` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionRequest<'a> {
    pub actor: &'a str,
    pub project_id: &'a str,
    pub channel: &'a str,
    pub target: &'a str,
    pub payload: &'a str,
    pub is_external: bool,
    pub is_plugin_write: bool,
    pub requires_human_ui: bool,
    pub from: TaskStatus,
    pub on: TaskEvent,
}

const _: () = assert!(std::mem::size_of::<AdmissionRequest<'_>>() <= 128);

/// Compact admission outcome (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionOutcome {
    pub transition: TransitionOut<TaskStatus, TaskEvent, TaskAction>,
    pub scope_valid: bool,
    pub permission_allowed: bool,
}

const _: () = assert!(std::mem::size_of::<AdmissionOutcome>() <= 64);

fn admission_check_scope<'a>(
    policy: &AdmissionPolicy,
    req: AdmissionRequest<'a>,
) -> Result<AdmissionRequest<'a>, String> {
    let wire = ScopeWire::new(req.actor, req.project_id, req.channel, req.is_external);
    scope_check_boundary(&policy.scope, wire)?;
    Ok(req)
}

fn admission_check_permission<'a>(
    policy: &AdmissionPolicy,
    req: AdmissionRequest<'a>,
) -> Result<AdmissionRequest<'a>, String> {
    perm_check_host_safety(&policy.permission, req.payload)?;
    let wire = PermissionWire::new(
        req.actor,
        req.channel,
        req.target,
        req.is_plugin_write,
        req.requires_human_ui,
    );
    perm_check_special_gates(&policy.permission, wire)
        .and_then(|w| perm_authorize_matrix(&policy.permission, w))?;
    Ok(req)
}

fn admission_reduce_fsm(
    policy: &AdmissionPolicy,
    req: AdmissionRequest<'_>,
) -> Result<AdmissionOutcome, String> {
    let transition = fsm_reduce_step(&policy.task_fsm, req.actor, req.from, req.on)?;
    Ok(AdmissionOutcome {
        transition,
        scope_valid: true,
        permission_allowed: true,
    })
}

/// Compiled L1 admission sub-circuit (`AdmissionSubChip`).
#[compile_chips(typed)]
pub fn admission_sub_chip<'a>(
) -> impl CompositeChip<AdmissionPolicy, AdmissionRequest<'a>, AdmissionOutcome> {
    StaticChain::bind_chips(
        "AdmissionSubChip",
        "admission_request",
        "admission_outcome",
        [
            Chip::new(
                "CheckScopeBoundary",
                "admission_request",
                "scoped_admission_request",
                Effect::Pure,
                admission_check_scope,
            ),
            Chip::new(
                "CheckPermissionGate",
                "scoped_admission_request",
                "authorized_admission_request",
                Effect::Pure,
                admission_check_permission,
            ),
            Chip::new(
                "ReduceAdmissionFsm",
                "authorized_admission_request",
                "admission_outcome",
                Effect::Pure,
                admission_reduce_fsm,
            ),
        ],
    )
}
