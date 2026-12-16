//! Ordered presentation policy. Storage, prompt loading and inbox IO stay in the runtime.
use ha_types::{MessageRole, ModelMessage, TaskStage, TaskStatus};
use crate::table_rows::{position, select};

/// A decision for one inference request. Never a layer of resumable history.
pub enum TransientPrompt {
    ExitContract(&'static str),
    EmptyResponse(&'static str),
    ToolFailure(String),
}

impl TransientPrompt {
    pub fn message(&self) -> ModelMessage {
        let text = match self {
            Self::ExitContract(text) | Self::EmptyResponse(text) => *text,
            Self::ToolFailure(text) => text.as_str(),
        };
        ModelMessage {
            role: MessageRole::User,
            content: text.to_owned(),
            images: vec![],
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
            matches: |o, _, _| o == "failed",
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
    select(RULES, |r| (r.matches)(outcome, folded, index_only))
        .expect("complete mutually-exclusive history visibility")
        .detail
}

/// Only committed fold events advance this boundary. A 100-row search index,
/// an ordinary append or a restart must never move it. Replay removals as of
/// the event, so a later deletion cannot promote an old summary back to detail.
pub const FOLD_EVENT: &str = "turn.compacted";

pub fn folded_ids(entries: &[ha_types::JournalEntry]) -> std::collections::HashSet<&str> {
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
            match e.kind.as_str() {
                "checkpoint.removed" => {
                    removed.insert(id);
                    None
                }
                "checkpoint"
                    if !removed.contains(id) && e.data.get("outcome")?.as_str()? != "rollback" =>
                {
                    Some(id)
                }
                _ => None,
            }
        })
        .skip(HISTORY.recent)
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Layer {
    System,
    Memory,
    Persona,
    Directive,
    Checkpoints,
    Active,
    Internal,
    Followup,
    Executor,
    Provider,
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
    select(INPUTS, |r| r.0 == kind).map(|r| r.1)
}

pub fn completion_boundary(entry: &ha_types::JournalEntry) -> Result<Option<bool>, ha_types::KernelError> {
    boundary_from(entry, crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE)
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
    use crate::status_projection_op::TASK_OUTCOME_CLASSIFICATION_TABLE;
    enum Effect { Replace, Finish }
    const HANDOFF: &[(&str, fn(&str) -> bool, Effect)] = &[
        ("task.closed", |_| true, Effect::Finish),
        ("checkpoint", |outcome| outcome == "continued", Effect::Replace),
        ("checkpoint", |outcome| select(TASK_OUTCOME_CLASSIFICATION_TABLE, |r| r.outcome == outcome)
            .is_some_and(|r| !r.is_rejected), Effect::Finish),
    ];
    for entry in entries.iter().rev() {
        let outcome = entry.data.get("outcome").and_then(|v| v.as_str()).unwrap_or_default();
        if let Some((_, _, effect)) = select(HANDOFF, |r| r.0 == entry.kind && r.1(outcome)) {
            return match effect {
                Effect::Replace => entry.data.get("checkpointId")?.as_str(),
                Effect::Finish => None,
            };
        }
    }
    None
}

pub(crate) fn boundary_from(
    entry: &ha_types::JournalEntry,
    outcomes: &[crate::status_projection_op::TaskOutcomeClassificationRow],
) -> Result<Option<bool>, ha_types::KernelError> {
    boundary_from_session(entry, outcomes, false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCompletionOutcomeRow {
    pub entry_kind: &'static str,
    pub shared_main: Option<bool>,
    pub outcome_matched: Option<bool>,
    pub is_rejected: Option<bool>,
    pub completed: Option<bool>,
}

// @table:decisions object=SessionCompletionOutcome module=context_op_layers
pub const SESSION_COMPLETION_OUTCOME_TABLE: &[SessionCompletionOutcomeRow] = &[
    SessionCompletionOutcomeRow {
        entry_kind: "task.started",
        shared_main: None,
        outcome_matched: None,
        is_rejected: None,
        completed: Some(false),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.failed",
        shared_main: None,
        outcome_matched: None,
        is_rejected: None,
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint.rollback",
        shared_main: None,
        outcome_matched: None,
        is_rejected: None,
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint",
        shared_main: None,
        outcome_matched: Some(false),
        is_rejected: None,
        completed: None,
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint",
        shared_main: Some(false),
        outcome_matched: Some(true),
        is_rejected: Some(false),
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint",
        shared_main: Some(false),
        outcome_matched: Some(true),
        is_rejected: Some(true),
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint",
        shared_main: Some(true),
        outcome_matched: Some(true),
        is_rejected: Some(false),
        completed: Some(false),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "checkpoint",
        shared_main: Some(true),
        outcome_matched: Some(true),
        is_rejected: Some(true),
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.closed",
        shared_main: Some(false),
        outcome_matched: None,
        is_rejected: None,
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.closed",
        shared_main: Some(true),
        outcome_matched: Some(false),
        is_rejected: None,
        completed: Some(true),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.closed",
        shared_main: Some(true),
        outcome_matched: Some(true),
        is_rejected: Some(false),
        completed: Some(false),
    },
    SessionCompletionOutcomeRow {
        entry_kind: "task.closed",
        shared_main: Some(true),
        outcome_matched: Some(true),
        is_rejected: Some(true),
        completed: Some(true),
    },
];

pub(crate) fn boundary_from_session(
    entry: &ha_types::JournalEntry,
    outcomes: &[crate::status_projection_op::TaskOutcomeClassificationRow],
    shared_main: bool,
) -> Result<Option<bool>, ha_types::KernelError> {
    let outcome_row = if matches!(entry.kind.as_str(), "checkpoint" | "task.closed") {
        let outcome = entry.data.get("outcome").and_then(|value| value.as_str());
        appsdk_table_engine::find_rule(outcomes, |row| Some(row.outcome) == outcome)
            .map_err(|code| ha_types::KernelError::Invalid(code.into()))?
    } else {
        None
    };
    let outcome_matched = outcome_row.is_some();
    let is_rejected = outcome_row.is_some_and(|r| r.is_rejected);
    appsdk_table_engine::find_rule(SESSION_COMPLETION_OUTCOME_TABLE, |r| {
        r.entry_kind == entry.kind
            && r.shared_main.is_none_or(|v| v == shared_main)
            && r.outcome_matched.is_none_or(|v| v == outcome_matched)
            && r.is_rejected.is_none_or(|v| v == is_rejected)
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
    user(Memory, 0),
    user(Persona, 0),
    user(Directive, 0),
    user(Checkpoints, 0),
    user(Active, 0),
    user(Internal, 0),
    user(Followup, 0),
    user(Executor, 8),
    user(Provider, 8),
    user(Diagnosis, 0),
    user(Inbox, 0),
];
pub const INTAKE_LAYERS: &[LayerRule] = &[SYSTEM, user(IntakeReference, 0), user(IntakeInput, 0)];

impl Layer {
    pub fn slot_id(self) -> &'static str {
        match self {
            Layer::System => "system",
            Layer::Memory => "memory",
            Layer::Persona => "persona",
            Layer::Directive => "directive",
            Layer::Checkpoints => "checkpoints",
            Layer::Active => "active",
            Layer::Internal => "internal",
            Layer::Followup => "followup",
            Layer::Executor => "executor",
            Layer::Provider => "provider",
            Layer::Inbox => "inbox",
            Layer::Diagnosis => "diagnosis",
            Layer::IntakeReference => "intake_reference",
            Layer::IntakeInput => "intake_input",
        }
    }
}

/// Only a live tail can contain native assistant/tool messages. The table orders
/// the remaining layers and assigns roles, regardless of collection order.
#[derive(Default)]
pub struct Layers(std::collections::BTreeMap<Layer, ModelMessage>);

impl Layers {
    pub fn put(&mut self, key: Layer, content: String, images: Vec<ha_types::ImageAttachment>) {
        self.0.insert(
            key,
            ModelMessage {
                role: MessageRole::User,
                content,
                images,
                tool_calls: vec![],
                tool_call_id: None,
            },
        );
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
            } else if let Some(mut msg) = self.0.remove(&rule.layer) {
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
    select(RULES, |r| (r.matches)(&facts))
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
        position(TURN_LAYERS, |r| r.layer == Active)
            .expect("live boundary"),
    )
}
