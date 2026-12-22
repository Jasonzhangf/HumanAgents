use ha_operators::fsm::*;

fn error_decision(
    state: &TurnStepCounters,
    kind: ErrorKind,
    retryable: bool,
    design: bool,
    backup: bool,
) -> TurnErrorDecision {
    state.error_plan(kind, retryable, design, false).resolve(backup, false)
}

#[test]
fn structured_error_is_not_reclassified_from_prose() {
    assert_eq!(classify_error_kind("provider.500", "cancelled by upstream"), ErrorKind::Upstream5xx);
    assert_eq!(classify_error_kind("tool.exec", "HTTP 500"), ErrorKind::ToolFailure);
    assert_eq!(classify_error_kind("future.code", "rate limit"), ErrorKind::Unknown);
}

#[test]
fn calling_model_admits_tools_and_failover_only_after_dispatch() {
    for op in [TurnOp::ExecuteTools, TurnOp::Failover] {
        assert!(!enabled_turn_operations(TurnLoopState::Preparing).iter().any(|r| r.op == op && r.enabled));
        assert!(enabled_turn_operations(TurnLoopState::CallingModel).iter().any(|r| r.op == op && r.enabled));
    }
}

#[test]
fn alternating_backends_and_empty_results_do_not_refill_the_request() {
    let mut state = TurnStepCounters::default();
    assert!(state.transition(TurnOp::Retry).is_err());
    assert_eq!(state, TurnStepCounters::default());
    state.transition(TurnOp::CallModel).unwrap();
    for attempt in 1..=10 {
        let decision = error_decision(&state, ErrorKind::Upstream5xx, true, false, true);
        if attempt == 4 {
            assert!(matches!(decision, TurnErrorDecision::Failover { .. }));
            state.transition(TurnOp::Failover).unwrap();
        } else {
            assert_eq!(decision, TurnErrorDecision::Retry);
            state.transition(TurnOp::Retry).unwrap();
        }
        state.transition(TurnOp::CallModel).unwrap();
        if attempt == 5 {
            state.transition(TurnOp::Empty).unwrap();
            state.transition(TurnOp::CallModel).unwrap();
        }
        assert_eq!(state.step_index, 1);
        assert_eq!(state.retry_budget.used(), attempt);
    }
    assert_eq!(error_decision(&state, ErrorKind::Unknown, true, false, true), TurnErrorDecision::FailTerminal);
    assert_eq!(error_decision(&state, ErrorKind::Aborted, true, false, true), TurnErrorDecision::Abort);
    // Nudge does NOT refill retry_budget on the same unprogressed response.
    state.transition(TurnOp::Nudge).unwrap();
    state.transition(TurnOp::CallModel).unwrap();
    assert_eq!(state.authority_nudge_count, 1);
    assert_eq!(state.retry_budget.used(), 10);
    assert_eq!(state.step_index, 2);
    assert_eq!(error_decision(&state, ErrorKind::Upstream5xx, true, true, true), TurnErrorDecision::FailTerminal);
    assert!(state.transition(TurnOp::Retry).is_err());
    assert!(state.transition(TurnOp::Failover).is_err());
    // Real forward progress (ExecuteTools) resets the per-step counters only: the ten
    // transient retries are per submitted delivery, so a new step cannot refill them.
    state.transition(TurnOp::ExecuteTools).unwrap();
    assert_eq!(state.authority_nudge_count, 0);
    assert_eq!(state.retry_budget.used(), 10);
    assert_eq!(state.step_retries, 0);
    state.after_output(false, false).unwrap();
    state.transition(TurnOp::CallModel).unwrap();
    assert_eq!((state.retry_budget.used(), state.empty_nudge_count, state.step_index), (10, 0, 3));
    assert_eq!(error_decision(&state, ErrorKind::Upstream5xx, true, false, true), TurnErrorDecision::FailTerminal);
    assert!(state.transition(TurnOp::Retry).is_err());
    assert!(state.transition(TurnOp::Failover).is_err());
    state.transition(TurnOp::ExecuteTools).unwrap();
    state.after_output(true, true).unwrap();
    state.transition(TurnOp::Finalize).unwrap();
    assert_eq!(state.phase, TurnLoopState::Aborted);
    assert!(state.transition(TurnOp::CallModel).is_err());
}

#[test]
fn only_an_admitted_lookup_uses_the_actual_backup_result() {
    use ErrorKind::Upstream5xx;
    use TurnErrorDecision::*;
    let mut state = TurnStepCounters::default();
    state.transition(TurnOp::CallModel).unwrap();
    assert!(!state.error_plan(Upstream5xx, true, false, false).needs_backup());
    for _ in 0..3 {
        state.transition(TurnOp::Retry).unwrap();
        state.transition(TurnOp::CallModel).unwrap();
    }
    let plan = state.error_plan(Upstream5xx, true, false, false);
    assert!(plan.needs_backup());
    assert_eq!(plan.resolve(false, false), Retry);
    assert_eq!(plan.resolve(true, false), Failover { delay_secs: 2 });
    assert_eq!(plan.resolve(true, true), Abort);
    assert!(!state.error_plan(Upstream5xx, true, false, true).needs_backup());
    assert!(!state.error_plan(Upstream5xx, true, true, false).needs_backup());
    assert!(!state.error_plan(ErrorKind::ToolFailure, false, false, false).needs_backup());
    assert_eq!(state.retry_budget.used(), 3);
}

#[test]
fn design_pin_and_cancel_take_precedence_over_routing() {
    let mut state = TurnStepCounters::default();
    state.transition(TurnOp::CallModel).unwrap();
    for _ in 0..3 {
        state.transition(TurnOp::Retry).unwrap();
    }
    assert_eq!(error_decision(&state, ErrorKind::Upstream5xx, true, true, true), TurnErrorDecision::Retry);
    assert_eq!(error_decision(&state, ErrorKind::Client4xx, false, true, true), TurnErrorDecision::FailTerminal);
    assert_eq!(error_decision(&state, ErrorKind::Aborted, false, false, true), TurnErrorDecision::Abort);
    state.transition(TurnOp::Nudge).unwrap();
    state.transition(TurnOp::CallModel).unwrap();
    assert_eq!(state.retry_budget.used(), 3);
    assert_eq!(error_decision(&state, ErrorKind::Upstream5xx, true, false, true), TurnErrorDecision::Retry);
    state.transition(TurnOp::Finish).unwrap();
    assert_eq!(state.retry_budget.used(), 3);
    assert_eq!(classify_turn_error_kind("", "Responses HTTP 404"), ErrorKind::Unknown);
}
