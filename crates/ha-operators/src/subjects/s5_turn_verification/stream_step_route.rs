// @chip:circuit-pure
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 2. S5StreamStepRouteChip: EvaluateTurnStepGuard -> RouteBackendOrModelStep
// ---------------------------------------------------------------------------

/// Stage within one live turn stream step evaluated by `S5_STREAM_STEP_ROUTE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStepStage {
    /// Entry of one loop iteration: abort check vs AGY/Pi branch vs HTTP prepare/compact.
    Entry {
        is_agy_backend: bool,
        agy_prepared: bool,
        is_pi_backend: bool,
        pi_prepared: bool,
    },
    /// After HTTP context preparation succeeded: abort check vs model invocation.
    Prepared,
    /// After model output / model error / checkpoint rotation: finalize vs continue/rotate/tools.
    PostStep {
        step_ended: bool,
        has_tool_calls: bool,
        rotated_checkpoint: bool,
    },
}

/// Input to `S5_STREAM_STEP_ROUTE`.
#[derive(Debug, Clone)]
pub struct StreamStepRouteRequest {
    pub turn_step: TurnStepRef,
    pub counters: TurnStepCounters,
    pub stage: StreamStepStage,
    pub aborted: bool,
}

/// Intermediate port after `TURN_TRANSITIONS` guard validation.
#[derive(Debug, Clone)]
pub struct GuardedTurnStep {
    pub turn_step: TurnStepRef,
    pub phase: TurnLoopState,
    pub stage: StreamStepStage,
    pub aborted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStepStageKind {
    Prepared,
    PostStep,
}

#[derive(Debug, Clone, Copy)]
pub struct StreamStepEntryRouteRule {
    pub aborted: Option<bool>,
    pub is_agy_backend: Option<bool>,
    pub agy_prepared: Option<bool>,
    pub is_pi_backend: Option<bool>,
    pub pi_prepared: Option<bool>,
    pub route: fn() -> (StreamStepRoute, bool),
}

// @table:decisions object=StreamStepEntryRoute module=s5_turn_verification
pub const STEP_ENTRY_ROUTE_TABLE: &[StreamStepEntryRouteRule] = &[
    StreamStepEntryRouteRule {
        aborted: Some(true),
        is_agy_backend: None,
        agy_prepared: None,
        is_pi_backend: None,
        pi_prepared: None,
        route: || (StreamStepRoute::Abort, false),
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(false),
        agy_prepared: None,
        is_pi_backend: Some(false),
        pi_prepared: None,
        route: || (StreamStepRoute::PrepareAndCompact, true),
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(true),
        agy_prepared: Some(false),
        is_pi_backend: Some(false),
        pi_prepared: None,
        route: || {
            (
                StreamStepRoute::AgyBranch {
                    needs_prepare: true,
                },
                true,
            )
        },
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(true),
        agy_prepared: Some(true),
        is_pi_backend: Some(false),
        pi_prepared: None,
        route: || {
            (
                StreamStepRoute::AgyBranch {
                    needs_prepare: false,
                },
                true,
            )
        },
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(false),
        agy_prepared: None,
        is_pi_backend: Some(true),
        pi_prepared: Some(false),
        route: || {
            (
                StreamStepRoute::PiBranch {
                    needs_prepare: true,
                },
                true,
            )
        },
    },
    StreamStepEntryRouteRule {
        aborted: Some(false),
        is_agy_backend: Some(false),
        agy_prepared: None,
        is_pi_backend: Some(true),
        pi_prepared: Some(true),
        route: || {
            (
                StreamStepRoute::PiBranch {
                    needs_prepare: false,
                },
                true,
            )
        },
    },
];

#[derive(Debug, Clone, Copy)]
pub struct StreamStepRouteRule {
    pub stage: StreamStepStageKind,
    pub aborted: Option<bool>,
    pub step_ended: Option<bool>,
    pub phase_is_aborted: Option<bool>,
    pub phase_is_failed: Option<bool>,
    pub has_tool_calls: Option<bool>,
    pub rotated_checkpoint: Option<bool>,
    pub build: fn(&GuardedTurnStep) -> AdmittedStreamStepRoute,
}

// @table:decisions object=StreamStepRoute module=s5_turn_verification
// Mutually-exclusive routing partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Entry stage routes through `STEP_ENTRY_ROUTE_TABLE`.
pub const S5_STREAM_STEP_ROUTE_TABLE: &[StreamStepRouteRule] = &[
    // Prepared: aborted -> Abort
    StreamStepRouteRule {
        stage: StreamStepStageKind::Prepared,
        aborted: Some(true),
        step_ended: None,
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::Abort,
            continue_loop: false,
        },
    },
    // Prepared: invoke model streaming codec
    StreamStepRouteRule {
        stage: StreamStepStageKind::Prepared,
        aborted: Some(false),
        step_ended: None,
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::ModelCall,
            continue_loop: true,
        },
    },
    // PostStep: ended in Aborted state -> Abort
    StreamStepRouteRule {
        stage: StreamStepStageKind::PostStep,
        aborted: None,
        step_ended: Some(true),
        phase_is_aborted: Some(true),
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::Abort,
            continue_loop: false,
        },
    },
    // PostStep: ended in Failed state -> FailTerminal
    StreamStepRouteRule {
        stage: StreamStepStageKind::PostStep,
        aborted: None,
        step_ended: Some(true),
        phase_is_aborted: Some(false),
        phase_is_failed: Some(true),
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::FailTerminal,
            continue_loop: false,
        },
    },
    // PostStep: ended cleanly (Finalizing / Done) -> SuccessFinalize
    StreamStepRouteRule {
        stage: StreamStepStageKind::PostStep,
        aborted: None,
        step_ended: Some(true),
        phase_is_aborted: Some(false),
        phase_is_failed: Some(false),
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::SuccessFinalize,
            continue_loop: false,
        },
    },
    // PostStep: not ended, aborted before next step -> Abort
    StreamStepRouteRule {
        stage: StreamStepStageKind::PostStep,
        aborted: Some(true),
        step_ended: Some(false),
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: None,
        rotated_checkpoint: None,
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::Abort,
            continue_loop: false,
        },
    },
    // PostStep: not ended, not aborted, tool batch continuation (no checkpoint rotation)
    StreamStepRouteRule {
        stage: StreamStepStageKind::PostStep,
        aborted: Some(false),
        step_ended: Some(false),
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: Some(true),
        rotated_checkpoint: Some(false),
        build: |g| AdmittedStreamStepRoute {
            turn_step: g.turn_step.clone(),
            route: StreamStepRoute::ToolBatchContinuation,
            continue_loop: true,
        },
    },
    // PostStep: not ended, not aborted, retry / backoff / failover / checkpoint rotation
    StreamStepRouteRule {
        stage: StreamStepStageKind::PostStep,
        aborted: Some(false),
        step_ended: Some(false),
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: Some(false),
        rotated_checkpoint: None,
        build: |g| {
            let failing_over = g.phase == TurnLoopState::FailingOver;
            AdmittedStreamStepRoute {
                turn_step: g.turn_step.clone(),
                route: StreamStepRoute::RetryBackoffOrRotate {
                    reset_codec_session: failing_over,
                    reset_agy_request: failing_over,
                },
                continue_loop: true,
            }
        },
    },
    // PostStep: not ended, not aborted, checkpoint rotated (even if tool calls were pending)
    StreamStepRouteRule {
        stage: StreamStepStageKind::PostStep,
        aborted: Some(false),
        step_ended: Some(false),
        phase_is_aborted: None,
        phase_is_failed: None,
        has_tool_calls: Some(true),
        rotated_checkpoint: Some(true),
        build: |g| {
            let failing_over = g.phase == TurnLoopState::FailingOver;
            AdmittedStreamStepRoute {
                turn_step: g.turn_step.clone(),
                route: StreamStepRoute::RetryBackoffOrRotate {
                    reset_codec_session: true,
                    reset_agy_request: failing_over,
                },
                continue_loop: true,
            }
        },
    },
];

/// Step 1: validates `TurnLoopState` and required `TurnOp` legality against `TURN_TRANSITIONS`.
/// Cold policy table injected into `s5_stream_step_route` via `&S5StreamStepRoutePolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S5StreamStepRoutePolicyTable {
    pub entry_rules: &'static [StreamStepEntryRouteRule],
    pub stage_rules: &'static [StreamStepRouteRule],
}

pub const DEFAULT_S5_STREAM_STEP_ROUTE_POLICY_TABLE: S5StreamStepRoutePolicyTable =
    S5StreamStepRoutePolicyTable {
        entry_rules: STEP_ENTRY_ROUTE_TABLE,
        stage_rules: S5_STREAM_STEP_ROUTE_TABLE,
    };

fn evaluate_turn_step_guard(
    _policy: &S5StreamStepRoutePolicyTable,
    req: StreamStepRouteRequest,
) -> Result<GuardedTurnStep, String> {
    let phase = req.counters.phase;
    let Some(()) = cmp::ne(phase, TurnLoopState::Unknown).then_some(()) else {
        return Err("turn loop phase is Unknown; refusing stream step routing".to_string());
    };
    let terminal_phase = logic::or3(
        cmp::eq(phase, TurnLoopState::Done),
        cmp::eq(phase, TurnLoopState::Failed),
        cmp::eq(phase, TurnLoopState::Aborted),
    );
    let required_op = 'op: {
        let StreamStepStage::PostStep { step_ended, .. } = req.stage else {
            let StreamStepStage::Entry {
                is_agy_backend,
                agy_prepared,
                is_pi_backend,
                pi_prepared,
            } = req.stage
            else {
                let Some(()) = logic::not(req.aborted).then_some(()) else {
                    break 'op mux::mux2(terminal_phase, TurnOp::Finalize, TurnOp::Abort);
                };
                break 'op TurnOp::CallModel;
            };
            let Some(()) = logic::not(req.aborted).then_some(()) else {
                break 'op mux::mux2(terminal_phase, TurnOp::Finalize, TurnOp::Abort);
            };
            let prepared = logic::or(
                logic::and(is_agy_backend, agy_prepared),
                logic::and(is_pi_backend, pi_prepared),
            );
            break 'op mux::mux2(prepared, TurnOp::CallModel, TurnOp::CompactContext);
        };
        let Some(()) = logic::not(step_ended).then_some(()) else {
            break 'op TurnOp::Finalize;
        };
        let Some(()) = logic::not(req.aborted).then_some(()) else {
            break 'op mux::mux2(terminal_phase, TurnOp::Finalize, TurnOp::Abort);
        };
        let can_continue = logic::or(
            is_turn_op_enabled(phase, TurnOp::CompactContext),
            is_turn_op_enabled(phase, TurnOp::CallModel),
        );
        let Some(()) = can_continue.then_some(()) else {
            return Err(format!(
                "turn phase `{phase:?}` cannot continue live stream loop under TURN_TRANSITIONS"
            ));
        };
        break 'op TurnOp::CompactContext;
    };
    let Some(()) = is_turn_op_enabled(phase, required_op).then_some(()) else {
        return Err(format!(
            "TURN_TRANSITIONS 拒绝在状态 `{phase:?}` 下执行 `{required_op:?}`"
        ));
    };
    Ok(GuardedTurnStep {
        turn_step: req.turn_step,
        phase,
        stage: req.stage,
        aborted: req.aborted,
    })
}

/// Step 2: routes `Entry` via `policy.entry_rules`
/// and `Prepared`/`PostStep` via `policy.stage_rules`.
fn route_backend_or_model_step(
    policy: &S5StreamStepRoutePolicyTable,
    guarded: GuardedTurnStep,
) -> Result<AdmittedStreamStepRoute, String> {
    let StreamStepStage::Entry {
        is_agy_backend,
        agy_prepared,
        is_pi_backend,
        pi_prepared,
    } = guarded.stage
    else {
        let (stage_kind, step_ended, has_tool_calls, rotated_checkpoint) = 'stage: {
            let StreamStepStage::Prepared = guarded.stage else {
                let StreamStepStage::PostStep {
                    step_ended,
                    has_tool_calls,
                    rotated_checkpoint,
                } = guarded.stage
                else {
                    return Err("entry stage handled before stage routing".to_string());
                };
                break 'stage (
                    StreamStepStageKind::PostStep,
                    step_ended,
                    has_tool_calls,
                    rotated_checkpoint,
                );
            };
            break 'stage (StreamStepStageKind::Prepared, false, false, false);
        };
        let phase_is_aborted = cmp::eq(guarded.phase, TurnLoopState::Aborted);
        let phase_is_failed = cmp::eq(guarded.phase, TurnLoopState::Failed);
        let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
        let rule = appsdk_table_engine::find_rule(policy.stage_rules, |r| {
            r.stage == stage_kind
                && m(r.aborted, guarded.aborted)
                && m(r.step_ended, step_ended)
                && m(r.phase_is_aborted, phase_is_aborted)
                && m(r.phase_is_failed, phase_is_failed)
                && m(r.has_tool_calls, has_tool_calls)
                && m(r.rotated_checkpoint, rotated_checkpoint)
        })
        .map_err(str::to_string)?
        .ok_or_else(|| "S5_STREAM_STEP_ROUTE_TABLE matched no rule".to_string())?;
        return Ok((rule.build)(&guarded));
    };
    let terminal_phase = logic::or3(
        cmp::eq(guarded.phase, TurnLoopState::Done),
        cmp::eq(guarded.phase, TurnLoopState::Failed),
        cmp::eq(guarded.phase, TurnLoopState::Aborted),
    ) || cmp::eq(guarded.phase, TurnLoopState::Unknown);
    let Some(()) = logic::not(terminal_phase).then_some(()) else {
        return Err(format!(
            "cannot enter step in terminal phase {:?}",
            guarded.phase
        ));
    };
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(policy.entry_rules, |r| {
        m(r.aborted, guarded.aborted)
            && m(r.is_agy_backend, is_agy_backend)
            && m(r.agy_prepared, agy_prepared)
            && m(r.is_pi_backend, is_pi_backend)
            && m(r.pi_prepared, pi_prepared)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "STEP_ENTRY_ROUTE_TABLE matched no rule".to_string())?;
    let (route, continue_loop) = (rule.route)();
    Ok(AdmittedStreamStepRoute {
        turn_step: guarded.turn_step,
        route,
        continue_loop,
    })
}

/// Compile-time wired S5 live stream step routing chip (`S5StreamStepRoute`).
#[compile_chips(typed)]
pub fn s5_stream_step_route(
) -> impl CompositeChip<S5StreamStepRoutePolicyTable, StreamStepRouteRequest, AdmittedStreamStepRoute>
{
    StaticChain::bind_chips(
        "S5StreamStepRoute",
        "stream_step_route_request",
        "admitted_stream_step_route",
        [
            Chip::new(
                "EvaluateTurnStepGuard",
                "stream_step_route_request",
                "guarded_turn_step",
                Effect::Pure,
                evaluate_turn_step_guard,
            ),
            Chip::new(
                "RouteBackendOrModelStep",
                "guarded_turn_step",
                "admitted_stream_step_route",
                Effect::Pure,
                route_backend_or_model_step,
            ),
        ],
    )
}
