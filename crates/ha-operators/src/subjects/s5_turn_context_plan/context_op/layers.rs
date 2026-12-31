//! Ordered presentation policy. Storage, prompt loading and inbox IO stay in the runtime.
use ha_types::{MessageRole, ModelMessage, TaskStage, TaskStatus};

/// A decision for one inference request. Never a layer of resumable history.
pub enum TransientPrompt {
    ExitContract(&'static str),
    EmptyResponse(&'static str),
    ToolFailure(String),
    /// Non-blocking advisory reminder injected after repeated identical tool calls.
    RepeatToolReminder(String),
    /// Single-step image delivery (e.g. `read_image`): sent once, never persisted in history.
    Images {
        text: String,
        images: Vec<ha_types::ImageAttachment>,
    },
}

impl TransientPrompt {
    pub fn message(&self) -> ModelMessage {
        let (text, images) = match self {
            Self::ExitContract(text) | Self::EmptyResponse(text) => (*text, Vec::new()),
            Self::ToolFailure(text) | Self::RepeatToolReminder(text) => (text.as_str(), Vec::new()),
            Self::Images { text, images } => (text.as_str(), images.clone()),
        };
        ModelMessage {
            role: MessageRole::User,
            content: text.to_owned(),
            images,
            tool_calls: vec![],
            tool_call_id: None,
        }
    }

}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryPolicy {
    pub recent: usize,
    pub detail_chars: usize,
    pub title_chars: usize,
    pub summary_chars: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryDetail {
    ErrorTitle,
    Title,
    Summary,
    Expanded,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resume {
    Rebuild,
    Refresh,
    Continue,
}

pub const HISTORY: HistoryPolicy = HistoryPolicy {
    recent: 10,
    detail_chars: 1024,
    title_chars: 50,
    summary_chars: 240,
};

pub fn history_detail(outcome: &str, folded: bool, index_only: bool) -> HistoryDetail {
    struct Row {
        matches: fn(&str, bool, bool) -> bool,
        detail: HistoryDetail,
    }
    const RULES: &[Row] = &[
        Row {
            matches: |o, f, _| o == "failed" && f,
            detail: HistoryDetail::Summary,
        },
        Row {
            matches: |o, f, _| o == "failed" && !f,
            detail: HistoryDetail::ErrorTitle,
        },
        Row {
            matches: |o, _, idx| o != "failed" && (idx || o == "continued"),
            detail: HistoryDetail::Title,
        },
        Row {
            matches: |o, f, idx| o != "failed" && !idx && o != "continued" && f,
            detail: HistoryDetail::Summary,
        },
        Row {
            matches: |o, f, idx| o != "failed" && !idx && o != "continued" && !f,
            detail: HistoryDetail::Expanded,
        },
    ];
    appsdk_table_engine::find_rule(RULES, |r| (r.matches)(outcome, folded, index_only)).expect("unique table rule")
        .expect("complete mutually-exclusive history visibility")
        .detail
}

/// Only committed fold events advance this boundary. A 100-row search index,
/// an ordinary append or a restart must never move it. Replay removals as of
/// the event, so a later deletion cannot promote an old summary back to detail.
pub const FOLD_EVENT: &str = "turn.compacted";

pub fn folded_ids(entries: &[ha_types::JournalEntry]) -> std::collections::HashSet<&str> {
    folded_ids_with_recent(entries, HISTORY.recent)
}

pub fn folded_ids_with_recent(
    entries: &[ha_types::JournalEntry],
    recent: usize,
) -> std::collections::HashSet<&str> {
    use std::collections::HashSet;
    let Some(index) = entries.iter().rposition(|e| e.kind == FOLD_EVENT) else {
        return HashSet::new();
    };
    let history = &entries[..index];
    if let Some(anchor) = entries[index].data.get("historyThroughId") {
        // Locate the original event even if its checkpoint has since been removed.
        let Some(id) = anchor.as_str() else {
            return HashSet::new();
        };
        let mut ids = HashSet::new();
        for entry in history.iter().filter(|e| e.kind == "checkpoint") {
            if let Some(key) = entry.data.get("checkpointId").and_then(|v| v.as_str()) {
                ids.insert(key);
                if key == id {
                    return ids;
                }
            }
        }
        return HashSet::new();
    }
    // Legacy receipts do not have an explicit cursor.
    let mut removed = HashSet::new();
    history
        .iter()
        .rev()
        .filter_map(|e| {
            let id = e.data.get("checkpointId")?.as_str()?;
            match classify_fold_checkpoint_event(&e.kind)? {
                FoldCheckpointEventKind::Removed => {
                    removed.insert(id);
                    None
                }
                FoldCheckpointEventKind::Saved => (!removed.contains(id)
                    && e.data.get("outcome")?.as_str()? != "rollback")
                .then_some(id),
            }
        })
        .skip(recent)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FoldCheckpointEventKind {
    Removed,
    Saved,
}

// @table:protocols id=ha_operators.fold_checkpoint_event_kind_wire object=FoldCheckpointEventKind direction=inbound protocol=fold-checkpoint-event-kind-wire module=context_op
const FOLD_CHECKPOINT_EVENT_KIND_TABLE: &[(&str, FoldCheckpointEventKind)] = &[
    ("checkpoint.removed", FoldCheckpointEventKind::Removed),
    ("checkpoint", FoldCheckpointEventKind::Saved),
];

fn classify_fold_checkpoint_event(kind: &str) -> Option<FoldCheckpointEventKind> {
    appsdk_table_engine::find_rule(FOLD_CHECKPOINT_EVENT_KIND_TABLE, |row| row.0 == kind)
        .expect("FOLD_CHECKPOINT_EVENT_KIND_TABLE must have unique event kinds")
        .map(|row| row.1)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Layer {
    System,
    Memory,
    Persona,
    Directive,
    Checkpoints,
    Active,
    CheckpointPointer,
    GoalPatchPointer,
    Internal,
    Followup,
    Executor,
    Provider,
    SwarmConcurrency,
    ExecutionScope,
    Inbox,
    Diagnosis,
    IntakeReference,
    IntakeInput,
}

use Layer::*;

#[derive(Clone, Copy, PartialEq)]
pub enum InputSource {
    Input,
    Wake,
    Provider,
}

pub fn input_source(kind: &str) -> Option<InputSource> {
    const INPUTS: &[(&str, InputSource)] = &[
        ("task.input", InputSource::Input),
        ("task.stall_self_wake", InputSource::Wake),
        ("provider.escalation", InputSource::Provider),
    ];
    appsdk_table_engine::find_rule(INPUTS, |r| r.0 == kind).expect("unique table rule").map(|r| r.1)
}

pub fn completion_boundary_for_session(
    entry: &ha_types::JournalEntry,
    shared_main: bool,
) -> Result<Option<bool>, ha_types::KernelError> {
    boundary_from_session(
        entry,
        crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE,
        shared_main,
    )
}

/// Ending a live transcript after a failure or pause does not finish its assignment.
/// The last replacement or formal completion determines which result can be resumed.
pub fn active_handoff(entries: &[ha_types::JournalEntry]) -> Option<&str> {
    use crate::checkpoint_op::{evaluate_reopen_handoff_kind, ReopenHandoffKind};
    enum Effect { ReplaceCheckpoint, ReplaceBranchedTarget, Finish }
    const HANDOFF: &[(&str, fn(&str) -> bool, Effect)] = &[
        ("task.closed", |_| true, Effect::Finish),
        ("checkpoint.branched", |_| true, Effect::ReplaceBranchedTarget),
        ("checkpoint", |outcome| outcome != "rollback" && matches!(
            evaluate_reopen_handoff_kind(outcome),
            ReopenHandoffKind::ActiveContinuation | ReopenHandoffKind::InterruptedResume
        ), Effect::ReplaceCheckpoint),
        ("checkpoint", |outcome| outcome != "rollback" && matches!(
            evaluate_reopen_handoff_kind(outcome),
            ReopenHandoffKind::CompletedDeliveryReference
        ), Effect::Finish),
    ];
    for entry in entries.iter().rev() {
        let outcome = entry.data.get("outcome").and_then(|v| v.as_str()).unwrap_or_default();
        if let Some((_, _, effect)) = appsdk_table_engine::find_rule(HANDOFF, |r| r.0 == entry.kind && r.1(outcome)).expect("unique table rule") {
            return match effect {
                Effect::ReplaceCheckpoint => entry.data.get("checkpointId")?.as_str(),
                Effect::ReplaceBranchedTarget => entry.data.get("targetCheckpointId")?.as_str(),
                Effect::Finish => None,
            };
        }
    }
    None
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCompletionOutcomeRow {
    pub entry_kind: &'static str,
    pub shared_main: Option<bool>,
    pub outcome_matched: Option<bool>,
    pub is_rejected: Option<bool>,
    pub is_failed: Option<bool>,
    pub completed: Option<bool>,
}

// @table:decisions object=SessionCompletionOutcome module=context_op_layers
pub const SESSION_COMPLETION_OUTCOME_TABLE: &[SessionCompletionOutcomeRow] = &[
    SessionCompletionOutcomeRow {
        entry_kind: "task.started",
        shared_main: None,
        outcome_matched: None,
        is_rejected: None,
        is_failed: None,
        completed: Some(false),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.failed",
        shared_main: None,
        outcome_matched: None,
        is_rejected: None,
        is_failed: None,
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint.rollback",
        shared_main: None,
        outcome_matched: None,
        is_rejected: None,
        is_failed: None,
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint",
        shared_main: None,
        outcome_matched: Some(false),
        is_rejected: None,
        is_failed: None,
        completed: None,
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint",
        shared_main: None,
        outcome_matched: Some(true),
        is_rejected: None,
        is_failed: Some(true),
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint",
        shared_main: None,
        outcome_matched: Some(true),
        is_rejected: None,
        is_failed: Some(false),
        completed: Some(false),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.closed",
        shared_main: Some(false),
        outcome_matched: None,
        is_rejected: None,
        is_failed: None,
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.closed",
        shared_main: Some(true),
        outcome_matched: Some(false),
        is_rejected: None,
        is_failed: None,
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.closed",
        shared_main: Some(true),
        outcome_matched: Some(true),
        is_rejected: Some(false),
        is_failed: None,
        completed: Some(false),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.closed",
        shared_main: Some(true),
        outcome_matched: Some(true),
        is_rejected: Some(true),
        is_failed: None,
        completed: Some(true),
    },
];

// @table:protocols id=ha_operators.session_outcome_bearing_event_wire object=SessionOutcomeBearingEvent direction=inbound protocol=session-outcome-bearing-event-wire module=context_op
const SESSION_OUTCOME_BEARING_EVENT_TABLE: &[(&str, bool)] = &[
    ("checkpoint", true),
    ("task.closed", true),
];

fn is_session_outcome_bearing_event(kind: &str) -> bool {
    appsdk_table_engine::find_rule(SESSION_OUTCOME_BEARING_EVENT_TABLE, |row| row.0 == kind)
        .expect("SESSION_OUTCOME_BEARING_EVENT_TABLE must have unique event kinds")
        .is_some_and(|row| row.1)
}

pub(crate) fn boundary_from_session(
    entry: &ha_types::JournalEntry,
    outcomes: &[(&'static str, bool)],
    shared_main: bool,
) -> Result<Option<bool>, ha_types::KernelError> {
    let carries_outcome = is_session_outcome_bearing_event(&entry.kind);
    let outcome = carries_outcome
        .then(|| entry.data.get("outcome").and_then(|value| value.as_str()))
        .flatten();
    let outcome_row = if carries_outcome {
        appsdk_table_engine::find_rule(outcomes, |row| Some(row.0) == outcome)
            .map_err(|code| ha_types::KernelError::Invalid(code.into()))?
    } else {
        None
    };
    let outcome_matched = outcome_row.is_some();
    let is_rejected = outcome_row.is_some_and(|r| r.1);
    let is_failed = outcome == Some("failed");
    appsdk_table_engine::find_rule(SESSION_COMPLETION_OUTCOME_TABLE, |r| {
        r.entry_kind == entry.kind
            && r.shared_main.is_none_or(|v| v == shared_main)
            && r.outcome_matched.is_none_or(|v| v == outcome_matched)
            && r.is_rejected.is_none_or(|v| v == is_rejected)
            && r.is_failed.is_none_or(|v| v == is_failed)
    })
    .map(|row| row.and_then(|r| r.completed))
    .map_err(|code| ha_types::KernelError::Invalid(code.into()))
}

#[derive(Clone, Copy)]
pub struct LayerRule {
    pub layer: Layer,
    pub role: MessageRole,
    pub dedup_tail: usize,
}

const fn user(layer: Layer, dedup_tail: usize) -> LayerRule {
    LayerRule {
        layer,
        role: MessageRole::User,
        dedup_tail,
    }
}

const SYSTEM: LayerRule = LayerRule {
    layer: System,
    role: MessageRole::System,
    dedup_tail: 0,
};

// @table:decisions object=ContextLayer module=context kind=assembly
pub const TURN_LAYERS: &[LayerRule] = &[
    SYSTEM,
    user(Persona, 0),
    user(Memory, 0),
    user(Checkpoints, 0),
    user(Directive, 0),
    user(Active, 0),
    user(CheckpointPointer, 0),
    user(GoalPatchPointer, 0),
    user(Internal, 0),
    user(Followup, 0),
    user(Executor, 8),
    user(Provider, 8),
    user(SwarmConcurrency, 0),
    user(ExecutionScope, 0),
    user(Diagnosis, 0),
    user(Inbox, 0),
];
pub const INTAKE_LAYERS: &[LayerRule] = &[SYSTEM, user(IntakeReference, 0), user(IntakeInput, 0)];

/// Only a live tail can contain native assistant/tool messages. The table orders
/// the remaining layers and assigns roles, regardless of collection order.
/// `Checkpoints` may hold multiple immutable append-only messages.
#[derive(Default)]
pub struct Layers(std::collections::BTreeMap<Layer, Vec<ModelMessage>>);

impl Layers {
    pub fn contains(&self, key: Layer) -> bool {
        self.0.get(&key).is_some_and(|msgs| !msgs.is_empty())
    }

    pub fn count(&self, key: Layer) -> usize {
        self.0.get(&key).map_or(0, Vec::len)
    }

    pub fn put(&mut self, key: Layer, content: String, images: Vec<ha_types::ImageAttachment>) {
        self.0.insert(
            key,
            vec![ModelMessage {
                role: MessageRole::User,
                content,
                images,
                tool_calls: vec![],
                tool_call_id: None,
            }],
        );
    }

    pub fn push(&mut self, key: Layer, content: String, images: Vec<ha_types::ImageAttachment>) {
        self.0.entry(key).or_default().push(ModelMessage {
            role: MessageRole::User,
            content,
            images,
            tool_calls: vec![],
            tool_call_id: None,
        });
    }

    pub fn extend_messages(&mut self, key: Layer, msgs: Vec<ModelMessage>) {
        if !msgs.is_empty() {
            self.0.entry(key).or_default().extend(msgs);
        }
    }

    pub fn compose(
        &mut self,
        rules: &[LayerRule],
        live: Vec<ModelMessage>,
    ) -> Vec<ModelMessage> {
        let mut live = live;
        let mut messages = Vec::new();
        for rule in rules {
            if rule.layer == Active {
                messages.append(&mut live);
            } else if let Some(layer_msgs) = self.0.remove(&rule.layer) {
                for mut msg in layer_msgs {
                    msg.role = rule.role;
                    if !messages
                        .iter()
                        .rev()
                        .take(rule.dedup_tail)
                        .any(|old| *old == msg)
                    {
                        messages.push(msg);
                    }
                }
            }
        }
        messages
    }
}

/// Keep the unfinished assistant/tool suffix when only the frozen inputs changed.
/// Completed turns are represented by their committed checkpoints.
pub fn resume(
    identity_matches: bool,
    status: TaskStatus,
    stage: Option<TaskStage>,
    archived: bool,
    completed: bool,
    prefix_matches: bool,
) -> Resume {
    resume_for_session(
        identity_matches,
        false,
        status,
        stage,
        archived,
        completed,
        prefix_matches,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTerminalRebuildRow {
    pub shared_main: bool,
    pub stage_is_closed: Option<bool>,
    pub status_is_terminal: Option<bool>,
    pub status_is_succeeded: Option<bool>,
    pub terminal_requires_rebuild: bool,
}

// @table:decisions object=SessionTerminalRebuild module=context_op_layers
pub const SESSION_TERMINAL_REBUILD_TABLE: &[SessionTerminalRebuildRow] = &[
    SessionTerminalRebuildRow {
        shared_main: true,
        stage_is_closed: None,
        status_is_terminal: Some(false),
        status_is_succeeded: None,
        terminal_requires_rebuild: false,
    },
    SessionTerminalRebuildRow {
        shared_main: true,
        stage_is_closed: None,
        status_is_terminal: Some(true),
        status_is_succeeded: Some(true),
        terminal_requires_rebuild: false,
    },
    SessionTerminalRebuildRow {
        shared_main: true,
        stage_is_closed: None,
        status_is_terminal: Some(true),
        status_is_succeeded: Some(false),
        terminal_requires_rebuild: true,
    },
    SessionTerminalRebuildRow {
        shared_main: false,
        stage_is_closed: Some(true),
        status_is_terminal: None,
        status_is_succeeded: None,
        terminal_requires_rebuild: true,
    },
    SessionTerminalRebuildRow {
        shared_main: false,
        stage_is_closed: Some(false),
        status_is_terminal: Some(true),
        status_is_succeeded: None,
        terminal_requires_rebuild: true,
    },
    SessionTerminalRebuildRow {
        shared_main: false,
        stage_is_closed: Some(false),
        status_is_terminal: Some(false),
        status_is_succeeded: None,
        terminal_requires_rebuild: false,
    },
];

/// Keep the unfinished assistant/tool suffix when only the frozen inputs changed.
/// Dedicated tasks rebuild after formal completion; shared main sessions continue warm across
/// succeeded turn completions and only rebuild on failure, archive, or explicit reset.
pub fn resume_for_session(
    identity_matches: bool,
    shared_main: bool,
    status: TaskStatus,
    stage: Option<TaskStage>,
    archived: bool,
    completed: bool,
    prefix_matches: bool,
) -> Resume {
    struct Facts {
        identity_matches: bool,
        archived: bool,
        completed: bool,
        terminal: bool,
        prefix_matches: bool,
    }
    struct Rule {
        matches: fn(&Facts) -> bool,
        mode: Resume,
    }
    const RULES: &[Rule] = &[
        Rule {
            matches: |f| !f.identity_matches || f.archived || f.completed || f.terminal,
            mode: Resume::Rebuild,
        },
        Rule {
            matches: |f| f.identity_matches && !f.archived && !f.completed && !f.terminal && !f.prefix_matches,
            mode: Resume::Refresh,
        },
        Rule {
            matches: |f| f.identity_matches && !f.archived && !f.completed && !f.terminal && f.prefix_matches,
            mode: Resume::Continue,
        },
    ];
    let stage_is_closed = stage == Some(TaskStage::Closed);
    let status_is_terminal = status.is_terminal();
    let status_is_succeeded = status == TaskStatus::Succeeded;
    let terminal = appsdk_table_engine::find_rule(SESSION_TERMINAL_REBUILD_TABLE, |r| {
        r.shared_main == shared_main
            && r.stage_is_closed.is_none_or(|v| v == stage_is_closed)
            && r.status_is_terminal.is_none_or(|v| v == status_is_terminal)
            && r.status_is_succeeded
                .is_none_or(|v| v == status_is_succeeded)
    })
    .expect("unambiguous session terminal rebuild policy")
    .expect("exhaustive session terminal rebuild policy")
    .terminal_requires_rebuild;
    let facts = Facts {
        identity_matches,
        archived,
        completed,
        terminal,
        prefix_matches,
    };
    appsdk_table_engine::find_rule(RULES, |r| (r.matches)(&facts)).expect("unique table rule")
        .expect("exhaustive mutually-exclusive resume policy")
        .mode
}

pub const RECENT_INPUTS: usize = 8;
pub const INBOX_LIMIT: usize = 12;
pub const INBOX_TITLE_CHARS: usize = 120;
pub const INTAKE_RECENT: usize = 6;
pub const INTAKE_TASKS: usize = 12;
pub const INTAKE_CHARS: usize = 240;

pub fn turn_sections() -> (&'static [LayerRule], &'static [LayerRule]) {
    TURN_LAYERS.split_at(
        TURN_LAYERS.iter().position(|r| r.layer == Active)
            .expect("live boundary"),
    )
}

#[cfg(test)]
mod session_completion_outcome_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn mk_entry(kind: &str, outcome: Option<&str>) -> ha_types::JournalEntry {
        let mut data = BTreeMap::new();
        if let Some(o) = outcome {
            data.insert("outcome".into(), serde_json::Value::String(o.into()));
        }
        ha_types::JournalEntry {
            seq: 1,
            ts: "2026-12-29T00:00:00Z".into(),
            kind: kind.into(),
            data,
        }
    }

    #[test]
    fn cooperative_checkpoints_stay_warm_while_failed_checkpoint_and_dedicated_close_rebuild() {
        for shared_main in [false, true] {
            assert_eq!(
                completion_boundary_for_session(&mk_entry("checkpoint", Some("succeeded")), shared_main).unwrap(),
                Some(false)
            );
            assert_eq!(
                completion_boundary_for_session(&mk_entry("checkpoint", Some("stopped")), shared_main).unwrap(),
                Some(false)
            );
            assert_eq!(
                completion_boundary_for_session(&mk_entry("checkpoint", Some("failed")), shared_main).unwrap(),
                Some(true)
            );
        }
        assert_eq!(
            completion_boundary_for_session(&mk_entry("task.closed", Some("succeeded")), false).unwrap(),
            Some(true)
        );
        assert_eq!(
            completion_boundary_for_session(&mk_entry("task.closed", Some("succeeded")), true).unwrap(),
            Some(false)
        );
        assert_eq!(
            completion_boundary_for_session(&mk_entry("task.closed", Some("failed")), true).unwrap(),
            Some(true)
        );
    }
}
