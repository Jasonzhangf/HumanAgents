//! Turn finalization planning chip: evaluates terminal disposition, warm context retention,
//! and completion summary metadata without performing disk/network IO.

use crate::inference::turn_fsm::TurnPhase;
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalDisposition {
    Completed,
    Failed,
    Aborted,
    SuspendedWaiting,
}

#[derive(Debug, Clone)]
pub struct TurnFinalizeInput {
    pub final_phase: TurnPhase,
    pub target_closed_or_terminal: bool,
    pub is_shared_main_session: bool,
    pub retain_on_shared_idle: bool,
    pub step_count: usize,
    pub tool_trace: Vec<String>,
    pub final_text: String,
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct EvaluatedTurnTerminal {
    pub input: TurnFinalizeInput,
    pub disposition: FinalDisposition,
}

#[derive(Debug, Clone)]
pub struct WarmRetentionDecision {
    pub evaluated: EvaluatedTurnTerminal,
    pub retain_warm_context: bool,
    pub clear_error_backoff: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnFinalizePlan {
    pub disposition: FinalDisposition,
    pub retain_warm_context: bool,
    pub clear_error_backoff: bool,
    pub summary: String,
    pub process_summary: String,
}

fn evaluate_turn_terminal_state(
    _: &(),
    input: TurnFinalizeInput,
) -> Result<EvaluatedTurnTerminal, String> {
    let disposition = match input.final_phase {
        TurnPhase::Aborted => FinalDisposition::Aborted,
        TurnPhase::Failed | TurnPhase::Unknown => FinalDisposition::Failed,
        TurnPhase::Done | TurnPhase::Finalizing => {
            if input.target_closed_or_terminal {
                FinalDisposition::Completed
            } else {
                FinalDisposition::SuspendedWaiting
            }
        }
        _ => FinalDisposition::SuspendedWaiting,
    };
    Ok(EvaluatedTurnTerminal { input, disposition })
}

fn plan_warm_context_retention(
    _: &(),
    evaluated: EvaluatedTurnTerminal,
) -> Result<WarmRetentionDecision, String> {
    let retain_warm_context = evaluated.disposition != FinalDisposition::Failed
        && evaluated.input.is_shared_main_session
        && evaluated.input.retain_on_shared_idle;
    let clear_error_backoff = matches!(
        evaluated.disposition,
        FinalDisposition::Completed | FinalDisposition::SuspendedWaiting
    );
    Ok(WarmRetentionDecision {
        evaluated,
        retain_warm_context,
        clear_error_backoff,
    })
}

fn build_completion_summary(
    _: &(),
    retention: WarmRetentionDecision,
) -> Result<TurnFinalizePlan, String> {
    let inp = &retention.evaluated.input;
    let summary = if let Some(err) = inp.failure_reason.as_deref().filter(|s| !s.trim().is_empty()) {
        err.chars().take(240).collect()
    } else if !inp.final_text.trim().is_empty() {
        inp.final_text.chars().take(240).collect()
    } else {
        format!("turn completed in {} step(s)", inp.step_count)
    };
    let process_summary = if inp.tool_trace.is_empty() {
        format!("steps={}", inp.step_count)
    } else {
        format!("steps={}, tools=[{}]", inp.step_count, inp.tool_trace.join(", "))
    };
    Ok(TurnFinalizePlan {
        disposition: retention.evaluated.disposition,
        retain_warm_context: retention.retain_warm_context,
        clear_error_backoff: retention.clear_error_backoff,
        summary,
        process_summary,
    })
}

/// Compile-time wired turn finalization planning chip.
#[compile_chips(typed)]
pub fn turn_finalize_chip() -> impl CompositeChip<(), TurnFinalizeInput, TurnFinalizePlan> {
    StaticChain::bind_chips(
        "TurnFinalize",
        "turn_finalize_input",
        "turn_finalize_plan",
        [
            Chip::new(
                "EvaluateTurnTerminalState",
                "turn_finalize_input",
                "evaluated_turn_terminal",
                Effect::Pure,
                evaluate_turn_terminal_state,
            ),
            Chip::new(
                "PlanWarmContextRetention",
                "evaluated_turn_terminal",
                "warm_retention_decision",
                Effect::Pure,
                plan_warm_context_retention,
            ),
            Chip::new(
                "BuildCompletionSummary",
                "warm_retention_decision",
                "turn_finalize_plan",
                Effect::Pure,
                build_completion_summary,
            ),
        ],
    )
}
