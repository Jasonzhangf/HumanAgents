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
    recent: 100,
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
    const BOUNDARIES: &[(&str, bool)] = &[
        ("task.started", false),
        ("task.closed", true),
        ("task.failed", true),
        ("checkpoint.rollback", true),
    ];
    if entry.kind == "checkpoint" {
        let outcome = entry.data.get("outcome").and_then(|value| value.as_str());
        return appsdk_table_engine::find_rule(outcomes, |row| Some(row.outcome) == outcome)
            .map(|row| row.map(|_| true))
            .map_err(|code| ha_types::KernelError::Invalid(code.into()));
    }
    appsdk_table_engine::find_rule(BOUNDARIES, |r| r.0 == entry.kind)
        .map(|row| row.map(|r| r.1))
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
    let facts = Facts {
        identity_matches,
        archived,
        completed,
        terminal: stage == Some(TaskStage::Closed) || status.is_terminal(),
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
