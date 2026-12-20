//! S5 Turn Context Assembly, Live Budget Rotation & AGY Payload Planner (`S5_TURN_CONTEXT_PLAN`):
//! pure, zero-IO `#[appsdk_chip_compiler::compile_chips(typed)]` `CompositeChip` circuits and
//! frozen cold policy tables extracted from `crates/ha-runtime/src/turn_loop/context.rs`.
//!
//! Compiled `Effect::Pure` circuits (all hot-port requests `<= 64` bytes):
//! 1. `S5TurnContextPrefixAndResumePlan`:
//!    `ResolveTurnDirectiveFromJournal -> ComposeFrozenPrefixAndHandoff -> ReconcileCachedLiveResumePrefix`
//! 2. `S5TurnContextTailProjectionPlan`:
//!    `ApplySavedHandoffTailToLive -> FoldJournalFollowupAndRuntimeNotices -> ComposeTailLayersAndDiagnosis`
//! 3. `S5StepContextBudgetPlan`:
//!    `EvaluateLiveAndFoldedWindow -> SliceCheckpointRotationWindow -> FitAuxiliaryCompactionPrompt`
//! 4. `S5AgyContextPreparationPlan`:
//!    `AppendLiveSwarmInputsAndEvaluateResume -> RenderFullAgyPayloadAndFoldIfNeeded`
//! 5. `S5CheckpointRotationCommitPlan`:
//!    `EvaluatePostRotationFinalBudget -> SplitDisplacedRetainedStepsOrPublish`

use crate::l0_shared::{L0ThresholdFold, l0_threshold_fold};
use crate::checkpoint_op::CommitCheckpointInput;
use crate::context_op::budget::{
    estimate, eval_messages_with_cursor, excerpt_work, Action, Budget, BudgetStepPlan, PlanAction,
    RotationReason, Stage, TokenCursor,
};
use crate::context_op::layers::{
    completion_boundary_for_session, input_source, resume_for_session, turn_sections, InputSource,
    Layer, Layers, Resume, FOLD_EVENT, HISTORY, RECENT_INPUTS, TURN_LAYERS,
};
use crate::context_op::{
    build_compaction_resume_instruction, build_live_turn_compaction_instruction,
    build_memory_reference_message, committed_boundary, extract_clean_human_input_text,
    folded_history, render_abandoned_branches_for_active, render_handoff_parts,
    render_history_index_only, sanitize_tool_call_pairing,
};
use crate::dag_sched_op::ManagerScopeDiagnosis;
use crate::fsm::approval_policy_op::{
    lookup_role_scope_and_tool, resolve_role_profile_id, ExecutionScopeKind,
};
use crate::fsm::object_coupling_table::SWARM_BOARD_INPUT;
use crate::fsm::{
    classify_task_input_source, ProjectSwarmConcurrencyPolicy, TaskInputSourceSpec,
};
use crate::retry_op::RetryError;
use crate::stream_fold_op::{
    agy_prompt_template, build_agy_prompt_payload, AgyPromptTemplateKind,
};
use crate::subjects::s5_turn_verification::{
    classify_board_delivery, evaluate_board_delivery_resolution, BoardBatchOutcome,
    BoardDeliveryResolutionRequest,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    committed_input_seq, committed_notice_seq, CachedLiveTurnContext, CheckpointData,
    CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord, InboxNotices, JournalEntry,
    KernelError, MessageRole, ModelMessage, ReusableAgySessionSnapshot, SubagentRole, TaskSnapshot,
    TurnCheckpointTail,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

pub mod agy_context;
pub mod helpers;
pub mod policy;
pub mod prefix;
pub mod rotation_commit;
pub mod step_budget;
pub mod tail;

pub use agy_context::*;
pub use helpers::*;
pub use policy::*;
pub use prefix::*;
pub use rotation_commit::*;
pub use step_budget::*;
pub use tail::*;

#[cfg(test)]
mod tests;
